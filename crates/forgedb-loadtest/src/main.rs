//! An end-to-end load generator for a running ForgeDB server.
//!
//! The Criterion benchmarks in `forgedb-db` measure the database layer in
//! process. This measures the thing an operator actually deploys: HTTP in,
//! authentication, policy, SQL, SQLite, JSON out.
//!
//! It is a **closed-loop** generator. Each worker owns one keep-alive
//! connection and sends its next request as soon as the previous response
//! arrives, so a figure here is the throughput at that concurrency, not an
//! arrival rate the server was asked to keep up with. Latency therefore grows
//! once the server saturates instead of a queue growing out of sight.
//!
//! Every response is checked against the status the case expects, and the
//! count of any that differed is printed beside the throughput. A fast number
//! cannot come from a server answering errors quickly.
//!
//! What it measures is a *pair* of machines when they are the same machine:
//! run on one host, the generator competes for CPU with the server it is
//! measuring. See `docs/BENCHMARKS.md`.

mod conn;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::Parser;
use conn::{Conn, Request};

/// Why a run could not start or could not finish.
#[derive(Debug, thiserror::Error)]
enum Error {
    /// The root certificate could not be read.
    #[error("could not read the root certificate `{path}`")]
    ReadCa {
        /// The file.
        path: PathBuf,
        /// Underlying failure.
        #[source]
        source: std::io::Error,
    },
    /// The root certificate file held none.
    #[error("`{path}` contains no certificate")]
    EmptyCa {
        /// The file.
        path: PathBuf,
    },
    /// rustls refused something.
    #[error("tls could not be configured")]
    Tls(#[source] Box<rustls::Error>),
    /// The server could not be reached or did not answer as expected.
    #[error("{0}")]
    Server(String),
    /// A URL that is not one.
    #[error("`{0}` is not a http:// or https:// url")]
    Url(String),
}

/// Measures a running ForgeDB server end to end.
#[derive(Debug, Parser)]
#[command(about, long_about = None)]
struct Args {
    /// Base URL of the server, e.g. http://127.0.0.1:8080.
    #[arg(long, default_value = "http://127.0.0.1:8080")]
    url: String,

    /// Root certificate to verify the server against, for an https URL.
    #[arg(long, value_name = "PATH")]
    ca: Option<PathBuf>,

    /// Dial this address instead of resolving the URL's host.
    ///
    /// The URL's host is still what the certificate is checked against and
    /// what the `Host` header carries. Use it when a name resolves to an
    /// address the server is not listening on: `localhost` resolves to `::1`
    /// first on Windows, and a server bound to `127.0.0.1` will not answer
    /// there, so each connection waits for the operating system to give up.
    #[arg(long, value_name = "HOST:PORT")]
    connect: Option<String>,

    /// Concurrency levels to sweep, comma separated.
    #[arg(long, default_value = "1,8,32,64", value_delimiter = ',')]
    connections: Vec<usize>,

    /// Seconds to measure each case for, after the warm-up.
    #[arg(long, default_value_t = 10)]
    seconds: u64,

    /// Seconds to run before measurement starts.
    #[arg(long, default_value_t = 2)]
    warmup: u64,

    /// Rows to seed into each table before measuring.
    #[arg(long, default_value_t = 1000)]
    rows: u32,

    /// Account the authenticated cases use. Created if it does not exist.
    #[arg(long, default_value = "loadtest@example.invalid")]
    email: String,

    /// Password for that account.
    #[arg(long, default_value = "loadtest-password-1")]
    password: String,

    /// Instead of a load run, measure connection setup this many times.
    #[arg(long, value_name = "SAMPLES")]
    handshake: Option<usize>,
}

/// One workload to measure.
#[derive(Debug, Clone)]
struct Case {
    name: &'static str,
    request: Request,
    expect: u16,
}

/// What one case's workers observed.
#[derive(Debug, Default)]
struct Outcome {
    /// Latency of every measured request, in nanoseconds.
    latencies: Vec<u64>,
    /// Responses whose status was not the one expected.
    unexpected: u64,
    /// Connections that failed and had to be re-established.
    errors: u64,
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let args = Args::parse();
    match run(args).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            let mut source = std::error::Error::source(&error);
            while let Some(cause) = source {
                eprintln!("  caused by: {cause}");
                source = cause.source();
            }
            std::process::ExitCode::FAILURE
        }
    }
}

async fn run(args: Args) -> Result<(), Error> {
    let (dialled, host, secure) = split_url(&args.url)?;
    let addr = args.connect.clone().unwrap_or(dialled);
    let tls = match (&args.ca, secure) {
        (Some(ca), _) => Some(Arc::new(conn::tls_config(ca)?)),
        (None, true) => {
            return Err(Error::Server(
                "an https url needs --ca naming the certificate to verify against".to_owned(),
            ));
        }
        (None, false) => None,
    };

    if let Some(samples) = args.handshake {
        return handshake(&addr, &host, tls.as_ref(), samples).await;
    }

    let token = sign_in(&addr, &host, tls.as_ref(), &args).await?;
    let owner = subject(&token)?;
    seed(&addr, &host, tls.as_ref(), &token, &owner, args.rows).await?;

    let cases = vec![
        Case {
            name: "health",
            request: get("/health", None),
            expect: 200,
        },
        Case {
            name: "select_20_open",
            request: get("/rest/v1/items?limit=20", None),
            expect: 200,
        },
        Case {
            name: "select_1_by_pk",
            request: get("/rest/v1/items?id=eq.500", None),
            expect: 200,
        },
        Case {
            name: "select_20_rls",
            request: get("/rest/v1/notes?limit=20", Some(token.clone())),
            expect: 200,
        },
        Case {
            name: "insert_one",
            request: Request {
                method: "POST",
                path: "/rest/v1/items".to_owned(),
                body: Some(r#"{"body":"load"}"#.to_owned()),
                token: None,
            },
            expect: 201,
        },
    ];

    println!(
        "url={} rows={} seconds={} warmup={}",
        args.url, args.rows, args.seconds, args.warmup
    );

    for connections in &args.connections {
        println!();
        println!("connections = {connections}");
        println!(
            "{:<18} {:>10} {:>9} {:>9} {:>9} {:>9} {:>9} {:>11} {:>7}",
            "case",
            "requests",
            "req/s",
            "mean ms",
            "p50 ms",
            "p95 ms",
            "p99 ms",
            "unexpected",
            "errors"
        );

        for case in &cases {
            let outcome = measure(
                &addr,
                &host,
                tls.as_ref(),
                case,
                *connections,
                Duration::from_secs(args.warmup),
                Duration::from_secs(args.seconds),
            )
            .await;

            let mut sorted = outcome.latencies;
            sorted.sort_unstable();
            let count = sorted.len();
            let mean = if count == 0 {
                0.0
            } else {
                sorted.iter().sum::<u64>() as f64 / count as f64 / 1e6
            };
            println!(
                "{:<18} {:>10} {:>9.0} {:>9.3} {:>9.3} {:>9.3} {:>9.3} {:>11} {:>7}",
                case.name,
                count,
                count as f64 / args.seconds as f64,
                mean,
                percentile(&sorted, 0.50),
                percentile(&sorted, 0.95),
                percentile(&sorted, 0.99),
                outcome.unexpected,
                outcome.errors,
            );
        }
    }
    Ok(())
}

/// Runs one case at one concurrency and collects every latency.
async fn measure(
    addr: &str,
    host: &str,
    tls: Option<&Arc<rustls::ClientConfig>>,
    case: &Case,
    connections: usize,
    warmup: Duration,
    duration: Duration,
) -> Outcome {
    let mut workers = Vec::with_capacity(connections);
    for _ in 0..connections {
        let addr = addr.to_owned();
        let host = host.to_owned();
        let tls = tls.cloned();
        let case = case.clone();
        workers.push(tokio::spawn(async move {
            let mut outcome = Outcome::default();
            let Ok(mut connection) = Conn::open(&addr, &host, tls.as_ref()).await else {
                outcome.errors += 1;
                return outcome;
            };

            let measure_from = Instant::now() + warmup;
            let until = measure_from + duration;
            while Instant::now() < until {
                let at = Instant::now();
                match connection.round_trip(&host, &case.request).await {
                    Ok((status, _)) => {
                        let elapsed = at.elapsed();
                        if at >= measure_from {
                            if status != case.expect {
                                outcome.unexpected += 1;
                            }
                            outcome.latencies.push(elapsed.as_nanos() as u64);
                        }
                    }
                    Err(_) => {
                        outcome.errors += 1;
                        match Conn::open(&addr, &host, tls.as_ref()).await {
                            Ok(fresh) => connection = fresh,
                            Err(_) => break,
                        }
                    }
                }
            }
            outcome
        }));
    }

    let mut total = Outcome::default();
    for worker in workers {
        if let Ok(outcome) = worker.await {
            total.latencies.extend(outcome.latencies);
            total.unexpected += outcome.unexpected;
            total.errors += outcome.errors;
        }
    }
    total
}

/// Measures what one connection costs to establish, with and without TLS.
///
/// Sequential, with a pause between connections, and small by default:
/// opening sockets in a burst exhausts the ephemeral port range and then
/// measures the operating system's retry timer rather than the handshake.
async fn handshake(
    addr: &str,
    host: &str,
    tls: Option<&Arc<rustls::ClientConfig>>,
    samples: usize,
) -> Result<(), Error> {
    let Some(tls) = tls else {
        return Err(Error::Server(
            "--handshake compares TCP with TLS, so it needs an https url and --ca".to_owned(),
        ));
    };

    let mut plain = Vec::with_capacity(samples);
    let mut secure = Vec::with_capacity(samples);
    for _ in 0..samples {
        let at = Instant::now();
        let connection = Conn::open(addr, host, None)
            .await
            .map_err(|error| Error::Server(format!("tcp connect failed: {error}")))?;
        plain.push(at.elapsed().as_nanos() as u64);
        drop(connection);
        tokio::time::sleep(Duration::from_millis(2)).await;

        let at = Instant::now();
        let connection = Conn::open(addr, host, Some(tls))
            .await
            .map_err(|error| Error::Server(format!("tls connect failed: {error}")))?;
        secure.push(at.elapsed().as_nanos() as u64);
        drop(connection);
        tokio::time::sleep(Duration::from_millis(2)).await;
    }

    println!(
        "{:<12} {:>6} {:>9} {:>9} {:>9}",
        "", "n", "mean ms", "p50 ms", "p95 ms"
    );
    for (label, mut values) in [("tcp only", plain), ("tcp + tls", secure)] {
        values.sort_unstable();
        let mean = values.iter().sum::<u64>() as f64 / values.len() as f64 / 1e6;
        println!(
            "{:<12} {:>6} {:>9.3} {:>9.3} {:>9.3}",
            label,
            values.len(),
            mean,
            percentile(&values, 0.50),
            percentile(&values, 0.95),
        );
    }
    Ok(())
}

/// Creates the account if it is new, then returns an access token.
async fn sign_in(
    addr: &str,
    host: &str,
    tls: Option<&Arc<rustls::ClientConfig>>,
    args: &Args,
) -> Result<String, Error> {
    let credentials = serde_json::json!({ "email": args.email, "password": args.password });
    let mut connection = Conn::open(addr, host, tls)
        .await
        .map_err(|error| Error::Server(format!("could not reach {}: {error}", args.url)))?;

    for (path, accept) in [
        ("/auth/v1/signup", 200u16),
        ("/auth/v1/token?grant_type=password", 200),
    ] {
        let request = Request {
            method: "POST",
            path: path.to_owned(),
            body: Some(credentials.to_string()),
            token: None,
        };
        let (status, body) = connection
            .round_trip(host, &request)
            .await
            .map_err(|error| Error::Server(format!("{path} failed: {error}")))?;
        if status == accept {
            let parsed: serde_json::Value = serde_json::from_str(&body)
                .map_err(|_| Error::Server(format!("{path} did not answer json")))?;
            return parsed["access_token"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| Error::Server(format!("{path} returned no access token")));
        }
        // 409 means the account is already there, so fall through to signing in.
        if status != 409 {
            return Err(Error::Server(format!("{path} answered {status}: {body}")));
        }
    }
    Err(Error::Server("could not obtain an access token".to_owned()))
}

/// Reads the `sub` claim without verifying the signature.
///
/// Safe here because the token was just issued to this process by the server
/// it will be sent back to; nothing is authorised on the strength of it.
fn subject(token: &str) -> Result<String, Error> {
    let payload = token
        .split('.')
        .nth(1)
        .ok_or_else(|| Error::Server("the access token is not a jwt".to_owned()))?;
    let decoded = base64url(payload)?;
    let parsed: serde_json::Value = serde_json::from_slice(&decoded)
        .map_err(|_| Error::Server("the access token payload is not json".to_owned()))?;
    parsed["sub"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::Server("the access token has no subject".to_owned()))
}

fn base64url(input: &str) -> Result<Vec<u8>, Error> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in input.bytes() {
        let Some(value) = ALPHABET.iter().position(|candidate| *candidate == byte) else {
            return Err(Error::Server(
                "the access token is not base64url".to_owned(),
            ));
        };
        buffer = (buffer << 6) | value as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Ok(out)
}

/// Fills both tables, so a read has something to read.
async fn seed(
    addr: &str,
    host: &str,
    tls: Option<&Arc<rustls::ClientConfig>>,
    token: &str,
    owner: &str,
    rows: u32,
) -> Result<(), Error> {
    let mut connection = Conn::open(addr, host, tls)
        .await
        .map_err(|error| Error::Server(format!("could not connect to seed: {error}")))?;

    for id in 1..=rows {
        for (path, body, auth) in [
            (
                "/rest/v1/items",
                serde_json::json!({ "id": id, "body": format!("item {id} body text") }),
                None,
            ),
            (
                "/rest/v1/notes",
                serde_json::json!({ "id": id, "owner": owner, "body": format!("note {id}") }),
                Some(token.to_owned()),
            ),
        ] {
            let request = Request {
                method: "POST",
                path: path.to_owned(),
                body: Some(body.to_string()),
                token: auth,
            };
            let (status, body) = connection
                .round_trip(host, &request)
                .await
                .map_err(|error| Error::Server(format!("seeding {path} failed: {error}")))?;
            // 409 is a row that a previous run already wrote, which is fine.
            if status != 201 && status != 409 {
                return Err(Error::Server(format!(
                    "seeding {path} answered {status}: {body}. Apply \
                     crates/forgedb-loadtest/bench.sql as a migration first."
                )));
            }
        }
    }
    eprintln!("seeded {rows} row(s) in items and notes");
    Ok(())
}

/// Splits a URL into an address to dial, a host name, and whether it is TLS.
fn split_url(url: &str) -> Result<(String, String, bool), Error> {
    let (secure, rest) = match url.split_once("://") {
        Some(("http", rest)) => (false, rest),
        Some(("https", rest)) => (true, rest),
        _ => return Err(Error::Url(url.to_owned())),
    };
    let authority = rest.split('/').next().unwrap_or(rest);
    if authority.is_empty() {
        return Err(Error::Url(url.to_owned()));
    }
    let host = authority
        .rsplit_once(':')
        .map_or(authority, |(host, _)| host)
        .to_owned();
    let addr = if authority.contains(':') {
        authority.to_owned()
    } else {
        format!("{authority}:{}", if secure { 443 } else { 80 })
    };
    Ok((addr, host, secure))
}

/// A percentile of already-sorted nanosecond latencies, in milliseconds.
fn percentile(sorted: &[u64], fraction: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let last = sorted.len() - 1;
    let index = ((last as f64) * fraction).round() as usize;
    sorted[index.min(last)] as f64 / 1e6
}

fn get(path: &str, token: Option<String>) -> Request {
    Request {
        method: "GET",
        path: path.to_owned(),
        body: None,
        token,
    }
}

#[cfg(test)]
// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn a_url_splits_into_an_address_a_host_and_a_scheme() {
        let (addr, host, secure) = split_url("http://127.0.0.1:8099").unwrap();
        assert_eq!(
            (addr.as_str(), host.as_str(), secure),
            ("127.0.0.1:8099", "127.0.0.1", false)
        );

        let (addr, host, secure) = split_url("https://app.example.com").unwrap();
        assert_eq!(
            (addr.as_str(), host.as_str(), secure),
            ("app.example.com:443", "app.example.com", true)
        );

        // The host is what a certificate is checked against, so a port must
        // not end up in it.
        let (addr, host, _) = split_url("https://localhost:8099/ignored").unwrap();
        assert_eq!(
            (addr.as_str(), host.as_str()),
            ("localhost:8099", "localhost")
        );
    }

    #[test]
    fn a_url_that_is_not_http_is_refused() {
        for raw in ["127.0.0.1:8099", "ftp://host", "http://", ""] {
            assert!(matches!(split_url(raw), Err(Error::Url(_))), "{raw}");
        }
    }

    #[test]
    fn percentiles_come_from_the_ends_of_the_distribution() {
        // 100 samples of 1 ms, 2 ms, ... 100 ms. Nearest rank over the
        // half-open index range, so p50 is the 51st sample rather than the
        // mean of the 50th and 51st; the convention is pinned here because
        // every latency figure in docs/BENCHMARKS.md depends on it.
        let sorted: Vec<u64> = (1..=100).map(|n| n * 1_000_000).collect();
        assert_eq!(percentile(&sorted, 0.50), 51.0);
        assert_eq!(percentile(&sorted, 0.95), 95.0);
        assert_eq!(percentile(&sorted, 0.99), 99.0);
        // p100 must index the last sample, not past it.
        assert_eq!(percentile(&sorted, 1.0), 100.0);
        assert_eq!(percentile(&[], 0.5), 0.0);
        assert_eq!(percentile(&[7_000_000], 0.99), 7.0);
    }

    #[test]
    fn a_token_subject_is_read_without_verifying_it() {
        // base64url of {"sub":"abc","role":"authenticated"}, unpadded.
        let payload = "eyJzdWIiOiJhYmMiLCJyb2xlIjoiYXV0aGVudGljYXRlZCJ9";
        assert_eq!(
            subject(&format!("header.{payload}.signature")).unwrap(),
            "abc"
        );
    }

    #[test]
    fn a_token_that_is_not_one_is_refused_rather_than_guessed_at() {
        for raw in ["nodots", "header..signature", "header.!!!!.signature"] {
            assert!(subject(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn base64url_decodes_without_padding_and_without_the_standard_alphabet() {
        assert_eq!(base64url("aGVsbG8").unwrap(), b"hello");
        // `+` and `/` belong to standard base64, not to base64url.
        assert!(base64url("ab+d").is_err());
    }
}
