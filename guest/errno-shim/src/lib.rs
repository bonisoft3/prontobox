#![cfg_attr(not(feature = "std"), no_std)]
use core::fmt;

#[derive(Copy, Clone, Eq, Ord, PartialEq, PartialOrd, Hash)]
pub struct Errno(pub i32);

impl fmt::Debug for Errno {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Errno").field("code", &self.0).finish()
    }
}

impl fmt::Display for Errno {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "OS error {}", self.0)
    }
}

impl From<Errno> for i32 {
    fn from(e: Errno) -> Self { e.0 }
}

#[cfg(feature = "std")]
impl std::error::Error for Errno {}

#[cfg(feature = "std")]
impl From<Errno> for std::io::Error {
    fn from(e: Errno) -> Self { std::io::Error::from_raw_os_error(e.0) }
}

pub fn errno() -> Errno { Errno(0) }
pub fn set_errno(_: Errno) {}
