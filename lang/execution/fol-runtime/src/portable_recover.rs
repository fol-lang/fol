use crate::value::FolBool;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolRecover<T, E> {
    Ok(T),
    Err(E),
}

impl<T: Default, E> Default for FolRecover<T, E> {
    fn default() -> Self {
        Self::Ok(T::default())
    }
}

impl<T, E> FolRecover<T, E> {
    #[inline(always)]
    pub fn ok(value: T) -> Self {
        Self::Ok(value)
    }

    #[inline(always)]
    pub fn err(error: E) -> Self {
        Self::Err(error)
    }

    #[inline(always)]
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok(_))
    }

    #[inline(always)]
    pub fn is_err(&self) -> bool {
        matches!(self, Self::Err(_))
    }

    #[inline]
    pub fn value_ref(&self) -> Option<&T> {
        match self {
            Self::Ok(value) => Some(value),
            Self::Err(_) => None,
        }
    }

    #[inline]
    pub fn error_ref(&self) -> Option<&E> {
        match self {
            Self::Ok(_) => None,
            Self::Err(error) => Some(error),
        }
    }

    #[inline]
    pub fn into_value(self) -> Option<T> {
        match self {
            Self::Ok(value) => Some(value),
            Self::Err(_) => None,
        }
    }

    #[inline]
    pub fn into_error(self) -> Option<E> {
        match self {
            Self::Ok(_) => None,
            Self::Err(error) => Some(error),
        }
    }

    #[inline]
    pub fn as_ref(&self) -> FolRecover<&T, &E> {
        match self {
            Self::Ok(value) => FolRecover::Ok(value),
            Self::Err(error) => FolRecover::Err(error),
        }
    }
}

impl<T, E> From<Result<T, E>> for FolRecover<T, E> {
    fn from(value: Result<T, E>) -> Self {
        match value {
            Ok(success) => Self::Ok(success),
            Err(error) => Self::Err(error),
        }
    }
}

impl<T, E> From<FolRecover<T, E>> for Result<T, E> {
    fn from(value: FolRecover<T, E>) -> Self {
        match value {
            FolRecover::Ok(success) => Ok(success),
            FolRecover::Err(error) => Err(error),
        }
    }
}

#[inline(always)]
pub fn check_recoverable<T, E>(value: &FolRecover<T, E>) -> FolBool {
    value.is_err()
}

#[inline(always)]
pub fn recoverable_succeeded<T, E>(value: &FolRecover<T, E>) -> FolBool {
    value.is_ok()
}
