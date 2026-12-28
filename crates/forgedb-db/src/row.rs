//! The driver-neutral result representation.

use std::sync::Arc;

use crate::error::{DbError, Result};
use crate::value::Value;

/// A result set: column names plus zero or more rows.
///
/// Column names are shared across rows rather than repeated per row.
#[derive(Debug, Clone, Default)]
pub struct Rows {
    columns: Arc<[String]>,
    rows: Vec<Vec<Value>>,
}

impl Rows {
    pub(crate) fn new(columns: Vec<String>, rows: Vec<Vec<Value>>) -> Self {
        Self {
            columns: columns.into(),
            rows,
        }
    }

    /// Column names, in result order.
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// Number of rows returned.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether the result set is empty.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Borrows the row at `index`, if present.
    pub fn get(&self, index: usize) -> Option<Row<'_>> {
        self.rows.get(index).map(|values| Row {
            columns: &self.columns,
            values,
        })
    }

    /// The first row, if the result set is not empty.
    pub fn first(&self) -> Option<Row<'_>> {
        self.get(0)
    }

    /// Iterates over rows.
    pub fn iter(&self) -> impl Iterator<Item = Row<'_>> {
        self.rows.iter().map(|values| Row {
            columns: &self.columns,
            values,
        })
    }
}

impl<'rows> IntoIterator for &'rows Rows {
    type Item = Row<'rows>;
    type IntoIter = Box<dyn Iterator<Item = Row<'rows>> + 'rows>;

    fn into_iter(self) -> Self::IntoIter {
        Box::new(self.iter())
    }
}

/// A borrowed row from a [`Rows`] result set.
#[derive(Debug, Clone, Copy)]
pub struct Row<'rows> {
    columns: &'rows [String],
    values: &'rows [Value],
}

impl<'rows> Row<'rows> {
    /// Column names, in result order.
    pub fn columns(&self) -> &'rows [String] {
        self.columns
    }

    /// Values, in result order.
    pub fn values(&self) -> &'rows [Value] {
        self.values
    }

    /// Value at a positional index.
    pub fn at(&self, index: usize) -> Option<&'rows Value> {
        self.values.get(index)
    }

    /// Value for a named column.
    pub fn column(&self, name: &str) -> Result<&'rows Value> {
        self.columns
            .iter()
            .position(|candidate| candidate == name)
            .and_then(|index| self.values.get(index))
            .ok_or_else(|| DbError::NoSuchColumn(name.to_owned()))
    }

    /// Pairs of column name and value, in result order.
    pub fn pairs(&self) -> impl Iterator<Item = (&'rows str, &'rows Value)> {
        self.columns
            .iter()
            .map(String::as_str)
            .zip(self.values.iter())
    }
}
