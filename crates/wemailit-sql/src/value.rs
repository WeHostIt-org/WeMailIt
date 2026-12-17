//! Parameter and column values, and their lenient conversions.
//!
//! The `Debug` output of [`Value`] and [`ValueRef`] shows the kind and the
//! length only, never the contents: values are often secrets (hashes,
//! ciphertexts, addresses) and `Debug` output ends up in logs.

use std::fmt;

/// An owned SQL value, for parameter lists built at run time
/// (`Vec<Value>` implements [`Params`]) and for reading a column whatever its
/// type.
#[derive(Clone, PartialEq)]
pub enum Value {
    /// SQL `NULL`.
    Null,
    /// Any integer (SQLite `INTEGER`; PostgreSQL `SMALLINT`/`INTEGER`/`BIGINT`).
    Integer(i64),
    /// A floating-point number.
    Real(f64),
    /// A boolean (PostgreSQL `BOOLEAN`; bound as 0/1 on SQLite).
    Bool(bool),
    /// UTF-8 text.
    Text(String),
    /// Bytes (SQLite `BLOB`, PostgreSQL `BYTEA`).
    Blob(Vec<u8>),
    /// A list of integers: a PostgreSQL `BIGINT[]` (for `= ANY(?)`), or a JSON
    /// array text on SQLite (for `IN (SELECT value FROM json_each(?))`).
    IntList(Vec<i64>),
}

/// A borrowed SQL value: what a [`Param`] binds and what a column holds.
#[derive(Clone, Copy, PartialEq)]
pub enum ValueRef<'a> {
    /// SQL `NULL`.
    Null,
    /// Any integer.
    Integer(i64),
    /// A floating-point number.
    Real(f64),
    /// A boolean.
    Bool(bool),
    /// UTF-8 text.
    Text(&'a str),
    /// Bytes.
    Blob(&'a [u8]),
    /// A list of integers (see [`Value::IntList`]).
    IntList(&'a [i64]),
}

impl ValueRef<'_> {
    /// The kind of value, for error messages (never the value itself).
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Integer(_) => "integer",
            Self::Real(_) => "real",
            Self::Bool(_) => "boolean",
            Self::Text(_) => "text",
            Self::Blob(_) => "blob",
            Self::IntList(_) => "integer list",
        }
    }

    /// An owned copy.
    pub fn to_owned_value(&self) -> Value {
        match *self {
            Self::Null => Value::Null,
            Self::Integer(i) => Value::Integer(i),
            Self::Real(f) => Value::Real(f),
            Self::Bool(b) => Value::Bool(b),
            Self::Text(s) => Value::Text(s.to_owned()),
            Self::Blob(b) => Value::Blob(b.to_vec()),
            Self::IntList(l) => Value::IntList(l.to_vec()),
        }
    }
}

impl Value {
    /// A borrowed view.
    pub fn as_ref(&self) -> ValueRef<'_> {
        match self {
            Self::Null => ValueRef::Null,
            Self::Integer(i) => ValueRef::Integer(*i),
            Self::Real(f) => ValueRef::Real(*f),
            Self::Bool(b) => ValueRef::Bool(*b),
            Self::Text(s) => ValueRef::Text(s),
            Self::Blob(b) => ValueRef::Blob(b),
            Self::IntList(l) => ValueRef::IntList(l),
        }
    }
}

fn redacted(f: &mut fmt::Formatter<'_>, v: ValueRef<'_>) -> fmt::Result {
    match v {
        ValueRef::Null => f.write_str("Null"),
        ValueRef::Integer(_) => f.write_str("Integer(..)"),
        ValueRef::Real(_) => f.write_str("Real(..)"),
        ValueRef::Bool(_) => f.write_str("Bool(..)"),
        ValueRef::Text(s) => write!(f, "Text({} bytes)", s.len()),
        ValueRef::Blob(b) => write!(f, "Blob({} bytes)", b.len()),
        ValueRef::IntList(l) => write!(f, "IntList({} items)", l.len()),
    }
}

impl fmt::Debug for ValueRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        redacted(f, *self)
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        redacted(f, self.as_ref())
    }
}

// ---------------------------------------------------------------------------
// Parameters
// ---------------------------------------------------------------------------

/// Something that can be bound as one statement parameter.
///
/// The error is a short reason (never the value), reported with the
/// parameter's position.
pub trait Param {
    /// The value to bind.
    ///
    /// # Errors
    ///
    /// When the value cannot be represented (an unsigned integer above
    /// `i64::MAX`).
    fn to_value(&self) -> Result<ValueRef<'_>, &'static str>;
}

const OUT_OF_RANGE_I64: &str = "integer out of range for a 64-bit signed integer";

macro_rules! param_int_lossless {
    ($($t:ty),*) => {$(
        impl Param for $t {
            fn to_value(&self) -> Result<ValueRef<'_>, &'static str> {
                Ok(ValueRef::Integer(i64::from(*self)))
            }
        }
    )*};
}
param_int_lossless!(i8, i16, i32, i64, u8, u16, u32);

macro_rules! param_int_checked {
    ($($t:ty),*) => {$(
        impl Param for $t {
            fn to_value(&self) -> Result<ValueRef<'_>, &'static str> {
                i64::try_from(*self).map(ValueRef::Integer).map_err(|_| OUT_OF_RANGE_I64)
            }
        }
    )*};
}
param_int_checked!(u64, usize, isize);

impl Param for bool {
    fn to_value(&self) -> Result<ValueRef<'_>, &'static str> {
        Ok(ValueRef::Bool(*self))
    }
}

impl Param for f64 {
    fn to_value(&self) -> Result<ValueRef<'_>, &'static str> {
        Ok(ValueRef::Real(*self))
    }
}

impl Param for f32 {
    fn to_value(&self) -> Result<ValueRef<'_>, &'static str> {
        Ok(ValueRef::Real(f64::from(*self)))
    }
}

impl Param for str {
    fn to_value(&self) -> Result<ValueRef<'_>, &'static str> {
        Ok(ValueRef::Text(self))
    }
}

impl Param for String {
    fn to_value(&self) -> Result<ValueRef<'_>, &'static str> {
        Ok(ValueRef::Text(self))
    }
}

impl Param for [u8] {
    fn to_value(&self) -> Result<ValueRef<'_>, &'static str> {
        Ok(ValueRef::Blob(self))
    }
}

impl Param for Vec<u8> {
    fn to_value(&self) -> Result<ValueRef<'_>, &'static str> {
        Ok(ValueRef::Blob(self))
    }
}

impl<const N: usize> Param for [u8; N] {
    fn to_value(&self) -> Result<ValueRef<'_>, &'static str> {
        Ok(ValueRef::Blob(self))
    }
}

impl Param for [i64] {
    fn to_value(&self) -> Result<ValueRef<'_>, &'static str> {
        Ok(ValueRef::IntList(self))
    }
}

impl Param for Vec<i64> {
    fn to_value(&self) -> Result<ValueRef<'_>, &'static str> {
        Ok(ValueRef::IntList(self))
    }
}

impl Param for Value {
    fn to_value(&self) -> Result<ValueRef<'_>, &'static str> {
        Ok(self.as_ref())
    }
}

impl Param for ValueRef<'_> {
    fn to_value(&self) -> Result<ValueRef<'_>, &'static str> {
        Ok(*self)
    }
}

impl<T: Param> Param for Option<T> {
    fn to_value(&self) -> Result<ValueRef<'_>, &'static str> {
        match self {
            Some(v) => v.to_value(),
            None => Ok(ValueRef::Null),
        }
    }
}

impl<T: Param + ?Sized> Param for &T {
    fn to_value(&self) -> Result<ValueRef<'_>, &'static str> {
        (**self).to_value()
    }
}

/// A whole parameter list: [`params!`](crate::params), `()`, an array, slice
/// or `Vec` of any one [`Param`] type (`[owner.as_str()]`, `[id1, id2]`,
/// `&[&dyn Param]`, a `Vec<Value>` built at run time), or `[]`.
///
/// Arrays are implemented for lengths 0 to 32 (as rusqlite does for 0 to
/// 16); `[]` binds nothing.
///
/// Text containing a NUL character is refused for every parameter list, on
/// both back ends ([`crate::Error::Param`], class
/// [`crate::ErrorClass::InvalidInput`]): PostgreSQL cannot store U+0000 in
/// text, so SQLite refuses it too and the two never differ.
pub trait Params {
    /// The values, in order.
    ///
    /// # Errors
    ///
    /// [`crate::Error::Param`] with the 1-based position of a value that
    /// cannot be bound.
    fn values(&self) -> crate::Result<Vec<ValueRef<'_>>>;
}

/// The reason given for text containing U+0000.
pub(crate) const NUL_IN_TEXT: &str = "text contains a NUL character";

fn collect<'a, T: Param + 'a, I: Iterator<Item = &'a T>>(
    iter: I,
) -> crate::Result<Vec<ValueRef<'a>>> {
    iter.enumerate()
        .map(|(i, p)| {
            let fail = |reason| crate::Error::Param {
                index: i + 1,
                reason,
            };
            match p.to_value().map_err(fail)? {
                ValueRef::Text(s) if s.contains('\0') => Err(fail(NUL_IN_TEXT)),
                v => Ok(v),
            }
        })
        .collect()
}

impl Params for () {
    fn values(&self) -> crate::Result<Vec<ValueRef<'_>>> {
        Ok(Vec::new())
    }
}

impl<T: Param> Params for &[T] {
    fn values(&self) -> crate::Result<Vec<ValueRef<'_>>> {
        collect(self.iter())
    }
}

impl<T: Param> Params for Vec<T> {
    fn values(&self) -> crate::Result<Vec<ValueRef<'_>>> {
        collect(self.iter())
    }
}

impl<T: Param> Params for &Vec<T> {
    fn values(&self) -> crate::Result<Vec<ValueRef<'_>>> {
        collect(self.iter())
    }
}

/// A parameter list built from an iterator ([`params_from_iter`]).
#[derive(Debug)]
pub struct ParamsFromIter<T>(Vec<T>);

/// A parameter list from an iterator of one [`Param`] type, like rusqlite's
/// `params_from_iter`: `params_from_iter(values.iter())` over a `Vec<Value>`
/// built at run time.
pub fn params_from_iter<I>(iter: I) -> ParamsFromIter<I::Item>
where
    I: IntoIterator,
    I::Item: Param,
{
    ParamsFromIter(iter.into_iter().collect())
}

impl<T: Param> Params for ParamsFromIter<T> {
    fn values(&self) -> crate::Result<Vec<ValueRef<'_>>> {
        collect(self.0.iter())
    }
}

// `[]` must infer a type, so length 0 is fixed to `&dyn Param` (as rusqlite
// does); the other lengths take any one `Param` type.
impl Params for [&dyn Param; 0] {
    fn values(&self) -> crate::Result<Vec<ValueRef<'_>>> {
        Ok(Vec::new())
    }
}

impl Params for &[&dyn Param; 0] {
    fn values(&self) -> crate::Result<Vec<ValueRef<'_>>> {
        Ok(Vec::new())
    }
}

macro_rules! params_arrays {
    ($($n:literal)*) => {$(
        impl<T: Param> Params for [T; $n] {
            fn values(&self) -> crate::Result<Vec<ValueRef<'_>>> {
                collect(self.iter())
            }
        }

        impl<T: Param> Params for &[T; $n] {
            fn values(&self) -> crate::Result<Vec<ValueRef<'_>>> {
                collect(self.iter())
            }
        }
    )*};
}
params_arrays!(1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32);

// ---------------------------------------------------------------------------
// Columns
// ---------------------------------------------------------------------------

/// A Rust type a column can be read into with [`crate::Row::get`].
///
/// The error is a reason built from kinds only, never the value.
pub trait FromValue: Sized {
    /// Converts one column value.
    ///
    /// # Errors
    ///
    /// When the column's kind does not fit (text into an integer), or an
    /// integer is out of range for the Rust type.
    fn from_value(value: ValueRef<'_>) -> Result<Self, String>;
}

fn wrong(expected: &str, found: ValueRef<'_>) -> String {
    format!("expected {expected}, found {}", found.kind())
}

fn as_i64(value: ValueRef<'_>) -> Result<i64, String> {
    match value {
        ValueRef::Integer(i) => Ok(i),
        ValueRef::Bool(b) => Ok(i64::from(b)),
        other => Err(wrong("an integer", other)),
    }
}

macro_rules! from_value_int {
    ($($t:ty),*) => {$(
        impl FromValue for $t {
            fn from_value(value: ValueRef<'_>) -> Result<Self, String> {
                let i = as_i64(value)?;
                <$t>::try_from(i).map_err(|_| {
                    format!("integer out of range for {}", stringify!($t))
                })
            }
        }
    )*};
}
from_value_int!(i8, i16, i32, u8, u16, u32, u64, usize, isize);

impl FromValue for i64 {
    fn from_value(value: ValueRef<'_>) -> Result<Self, String> {
        as_i64(value)
    }
}

impl FromValue for bool {
    /// `BOOLEAN`, or an integer (any value other than 0 is true, as rusqlite
    /// reads it).
    fn from_value(value: ValueRef<'_>) -> Result<Self, String> {
        match value {
            ValueRef::Bool(b) => Ok(b),
            ValueRef::Integer(i) => Ok(i != 0),
            other => Err(wrong("a boolean", other)),
        }
    }
}

impl FromValue for f64 {
    fn from_value(value: ValueRef<'_>) -> Result<Self, String> {
        match value {
            ValueRef::Real(f) => Ok(f),
            #[allow(clippy::cast_precision_loss)] // as SQLite converts
            ValueRef::Integer(i) => Ok(i as f64),
            other => Err(wrong("a real", other)),
        }
    }
}

impl FromValue for String {
    fn from_value(value: ValueRef<'_>) -> Result<Self, String> {
        match value {
            ValueRef::Text(s) => Ok(s.to_owned()),
            other => Err(wrong("text", other)),
        }
    }
}

impl FromValue for Vec<u8> {
    fn from_value(value: ValueRef<'_>) -> Result<Self, String> {
        match value {
            ValueRef::Blob(b) => Ok(b.to_vec()),
            ValueRef::Text(s) => Ok(s.as_bytes().to_vec()),
            other => Err(wrong("a blob", other)),
        }
    }
}

impl FromValue for Value {
    fn from_value(value: ValueRef<'_>) -> Result<Self, String> {
        Ok(value.to_owned_value())
    }
}

impl<T: FromValue> FromValue for Option<T> {
    fn from_value(value: ValueRef<'_>) -> Result<Self, String> {
        match value {
            ValueRef::Null => Ok(None),
            other => T::from_value(other).map(Some),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_bind_losslessly_or_refuse() {
        assert_eq!(u32::MAX.to_value(), Ok(ValueRef::Integer(4_294_967_295)));
        assert_eq!(i8::MIN.to_value(), Ok(ValueRef::Integer(-128)));
        assert_eq!(
            (i64::MAX as u64).to_value(),
            Ok(ValueRef::Integer(i64::MAX))
        );
        assert_eq!(u64::MAX.to_value(), Err(OUT_OF_RANGE_I64));
        assert_eq!(Some(5u16).to_value(), Ok(ValueRef::Integer(5)));
        assert_eq!(None::<u16>.to_value(), Ok(ValueRef::Null));
        assert_eq!((&&7i32).to_value(), Ok(ValueRef::Integer(7)));
    }

    #[test]
    fn params_report_the_position_not_the_value() {
        let big = u64::MAX;
        let err = crate::params![1, "x", big].values().unwrap_err();
        let text = err.to_string();
        assert!(text.contains("parameter 3"), "{text}");
        assert!(!text.contains(&big.to_string()), "{text}");
    }

    #[test]
    fn arrays_slices_and_vecs_are_parameter_lists() {
        let owner = String::from("o");
        assert_eq!([owner.as_str()].values().unwrap(), [ValueRef::Text("o")]);
        assert_eq!(
            [1i64, 2].values().unwrap(),
            [ValueRef::Integer(1), ValueRef::Integer(2)]
        );
        assert_eq!((&[3u32][..]).values().unwrap(), [ValueRef::Integer(3)]);
        assert_eq!(vec![Some(true), None].values().unwrap().len(), 2);
        assert_eq!([].values().unwrap(), Vec::<ValueRef<'_>>::new());
        let mixed: Vec<Value> = vec![Value::Null, Value::Integer(1)];
        assert_eq!(Params::values(&&mixed).unwrap().len(), 2);
        let big = [0u64, u64::MAX].values().unwrap_err().to_string();
        assert!(big.contains("parameter 2"), "{big}");
        let built = vec![Value::Integer(4), Value::Text("t".into())];
        assert_eq!(
            params_from_iter(built.iter()).values().unwrap(),
            [ValueRef::Integer(4), ValueRef::Text("t")]
        );
        assert_eq!(params_from_iter(built).values().unwrap().len(), 2);
        let nul = params_from_iter(["a\0"]).values().unwrap_err();
        assert!(matches!(nul, crate::Error::Param { index: 1, .. }), "{nul}");
    }

    #[test]
    fn nul_in_text_is_refused_for_every_list() {
        for err in [
            crate::params!["ok", "a\0b"].values().unwrap_err(),
            ["ok", "a\0b"].values().unwrap_err(),
            vec![Value::Text("a\0".into())].values().unwrap_err(),
        ] {
            assert!(
                matches!(
                    err,
                    crate::Error::Param {
                        reason: NUL_IN_TEXT,
                        ..
                    }
                ),
                "{err}"
            );
            assert_eq!(err.class(), crate::ErrorClass::InvalidInput);
        }
        assert!(crate::params![b"a\0b" as &[u8]].values().is_ok());
    }

    #[test]
    fn reading_is_lenient_like_rusqlite() {
        assert_eq!(i64::from_value(ValueRef::Bool(true)), Ok(1));
        assert_eq!(bool::from_value(ValueRef::Integer(0)), Ok(false));
        assert_eq!(bool::from_value(ValueRef::Integer(1)), Ok(true));
        assert_eq!(bool::from_value(ValueRef::Integer(7)), Ok(true));
        assert_eq!(
            u32::from_value(ValueRef::Integer(4_294_967_295)),
            Ok(u32::MAX)
        );
        assert!(u32::from_value(ValueRef::Integer(-1)).is_err());
        assert!(u32::from_value(ValueRef::Integer(1 << 32)).is_err());
        assert_eq!(f64::from_value(ValueRef::Integer(2)), Ok(2.0));
        assert_eq!(Option::<i64>::from_value(ValueRef::Null), Ok(None));
        assert!(i64::from_value(ValueRef::Null).is_err());
        assert!(i64::from_value(ValueRef::Text("5")).is_err());
        assert!(String::from_value(ValueRef::Integer(5)).is_err());
        assert_eq!(
            Vec::<u8>::from_value(ValueRef::Text("ab")),
            Ok(b"ab".to_vec())
        );
    }

    #[test]
    fn conversion_errors_name_kinds_only() {
        let err = i64::from_value(ValueRef::Text("secret@example.org")).unwrap_err();
        assert_eq!(err, "expected an integer, found text");
    }

    #[test]
    fn debug_never_shows_contents() {
        let v = Value::Text("hunter2".into());
        let shown = format!("{v:?} {:?}", ValueRef::Blob(b"\x01\x02"));
        assert!(!shown.contains("hunter2"), "{shown}");
        assert_eq!(shown, "Text(7 bytes) Blob(2 bytes)");
        assert_eq!(format!("{:?}", Value::Integer(42)), "Integer(..)");
    }
}
