//! Who is making a request.

/// The role a request carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// No credential was presented.
    Anonymous,
    /// A valid user access token was presented.
    Authenticated,
    /// The service-role credential was presented. Bypasses policy.
    ServiceRole,
}

impl Role {
    /// The string a policy sees from `auth.role()`.
    ///
    /// These match Supabase's role names so that policies written against
    /// Supabase read the same way.
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Anonymous => "anon",
            Role::Authenticated => "authenticated",
            Role::ServiceRole => "service_role",
        }
    }
}

/// The verified identity behind a request.
///
/// Only ever constructed from a *verified* token, or as [`Identity::anonymous`].
/// There is no way to build an authenticated identity from unverified input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// The authenticated user's id, if there is one.
    user_id: Option<String>,
    /// The role this request carries.
    pub role: Role,
}

impl Identity {
    /// An unauthenticated request.
    pub fn anonymous() -> Self {
        Self {
            user_id: None,
            role: Role::Anonymous,
        }
    }

    /// A request carrying a verified user access token.
    pub fn authenticated(user_id: impl Into<String>) -> Self {
        Self {
            user_id: Some(user_id.into()),
            role: Role::Authenticated,
        }
    }

    /// A request carrying the service-role credential.
    ///
    /// Has no user id: service-role access is not a user session, and
    /// `auth.uid()` is NULL for it. A policy referencing `auth.uid()` would
    /// therefore match nothing — but the service role bypasses policy anyway,
    /// so this never arises in practice.
    pub fn service_role() -> Self {
        Self {
            user_id: None,
            role: Role::ServiceRole,
        }
    }

    /// The value `auth.uid()` resolves to, if any.
    pub fn user_id(&self) -> Option<&str> {
        self.user_id.as_deref()
    }

    /// Whether this request carries a verified user session.
    pub fn is_authenticated(&self) -> bool {
        matches!(self.role, Role::Authenticated)
    }
}

impl Default for Identity {
    fn default() -> Self {
        Self::anonymous()
    }
}
