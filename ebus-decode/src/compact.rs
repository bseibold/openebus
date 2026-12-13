//! Compact strings and lists for the library tables: either borrowed for
//! `'static` (a generated table in flash) or owned (loaded at run time),
//! like a `Cow<'static, _>`, but a pointer and a length (8 bytes on a 32-bit
//! target instead of 12): the top bit of the length tells which. `Option`s
//! of them are no larger (the pointer is never null).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::marker::PhantomData;
use core::ops::Deref;
use core::ptr::NonNull;

const OWNED: usize = 1 << (usize::BITS - 1);

/// A string of the library: `&'static str` or owned.
pub struct Str {
    ptr: NonNull<u8>,
    /// Length, `OWNED` set for a `Box<str>`.
    len: usize,
}

// like `&'static str` and `Box<str>`
unsafe impl Send for Str {}
unsafe impl Sync for Str {}

impl Str {
    /// A borrowed string (const: for generated tables).
    pub const fn from_static(s: &'static str) -> Self {
        assert!(s.len() & OWNED == 0);
        Self {
            // SAFETY: from a reference
            ptr: unsafe { NonNull::new_unchecked(s.as_ptr().cast_mut()) },
            len: s.len(),
        }
    }

    /// A borrowed string at an address that is not readable yet: a table
    /// being written to flash at the place it will be mapped to
    /// (`layout`).
    ///
    /// # Safety
    ///
    /// Once the `Str` is read, `ptr..ptr + len` must hold UTF-8 for the rest
    /// of the program; `ptr` is not null.
    pub const unsafe fn from_raw_parts(ptr: *const u8, len: usize) -> Self {
        assert!(len & OWNED == 0);
        Self {
            // SAFETY: not null (the caller's promise)
            ptr: unsafe { NonNull::new_unchecked(ptr.cast_mut()) },
            len,
        }
    }

    pub fn as_str(&self) -> &str {
        // SAFETY: `ptr` and the length come from a `str` that lives as long
        // as `self` (static, or owned by it)
        unsafe {
            core::str::from_utf8_unchecked(core::slice::from_raw_parts(
                self.ptr.as_ptr(),
                self.len & !OWNED,
            ))
        }
    }
}

impl From<&'static str> for Str {
    fn from(s: &'static str) -> Self {
        Self::from_static(s)
    }
}

impl From<String> for Str {
    fn from(s: String) -> Self {
        let len = s.len();
        assert!(len & OWNED == 0);
        let raw = Box::into_raw(s.into_boxed_str());
        Self {
            // SAFETY: from a `Box`
            ptr: unsafe { NonNull::new_unchecked(raw.cast::<u8>()) },
            len: len | OWNED,
        }
    }
}

impl Drop for Str {
    fn drop(&mut self) {
        if self.len & OWNED != 0 {
            let len = self.len & !OWNED;
            // SAFETY: made by `From<String>` from a `Box<str>` of this length
            drop(unsafe {
                Box::from_raw(
                    core::ptr::slice_from_raw_parts_mut(self.ptr.as_ptr(), len) as *mut str
                )
            });
        }
    }
}

impl Clone for Str {
    fn clone(&self) -> Self {
        if self.len & OWNED != 0 {
            Self::from(String::from(self.as_str()))
        } else {
            Self {
                ptr: self.ptr,
                len: self.len,
            }
        }
    }
}

impl Deref for Str {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for Str {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl core::borrow::Borrow<str> for Str {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl PartialEq for Str {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for Str {}

impl PartialEq<str> for Str {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<String> for Str {
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other.as_str()
    }
}

impl PartialEq<&str> for Str {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl fmt::Debug for Str {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl fmt::Display for Str {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.as_str(), f)
    }
}

/// A list of the library: `&'static [T]` or owned.
pub struct List<T> {
    ptr: NonNull<T>,
    /// Length, `OWNED` set for a `Box<[T]>`.
    len: usize,
    _owns: PhantomData<T>,
}

// like `&'static [T]` (needs `T: Sync` to be sent) and `Box<[T]>`
unsafe impl<T: Send + Sync> Send for List<T> {}
unsafe impl<T: Send + Sync> Sync for List<T> {}

impl<T> List<T> {
    /// A borrowed list (const: for generated tables).
    pub const fn from_static(items: &'static [T]) -> Self {
        assert!(items.len() & OWNED == 0);
        Self {
            // SAFETY: from a reference
            ptr: unsafe { NonNull::new_unchecked(items.as_ptr().cast_mut()) },
            len: items.len(),
            _owns: PhantomData,
        }
    }

    /// A borrowed list at an address that is not readable yet (see
    /// [`Str::from_raw_parts`]).
    ///
    /// # Safety
    ///
    /// Once the `List` is read, `ptr` must point to `len` valid, aligned
    /// `T`s for the rest of the program; `ptr` is not null.
    pub const unsafe fn from_raw_parts(ptr: *const T, len: usize) -> Self {
        assert!(len & OWNED == 0);
        Self {
            // SAFETY: not null (the caller's promise)
            ptr: unsafe { NonNull::new_unchecked(ptr.cast_mut()) },
            len,
            _owns: PhantomData,
        }
    }

    /// The address of the items (without reading them).
    pub fn addr(&self) -> usize {
        self.ptr.as_ptr() as usize
    }

    pub fn as_slice(&self) -> &[T] {
        // SAFETY: as for `Str`
        unsafe { core::slice::from_raw_parts(self.ptr.as_ptr(), self.len & !OWNED) }
    }
}

impl<T> Default for List<T> {
    fn default() -> Self {
        Self {
            ptr: NonNull::dangling(),
            len: 0,
            _owns: PhantomData,
        }
    }
}

impl<T: Clone> List<T> {
    /// The items to change, made owned first if borrowed.
    pub fn to_mut(&mut self) -> &mut [T] {
        if self.len & OWNED == 0 {
            *self = Self::from(self.as_slice().to_vec());
        }
        // SAFETY: owned by `self`, borrowed mutably
        unsafe { core::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len & !OWNED) }
    }
}

impl<T> From<&'static [T]> for List<T> {
    fn from(items: &'static [T]) -> Self {
        Self::from_static(items)
    }
}

impl<T> From<Vec<T>> for List<T> {
    fn from(items: Vec<T>) -> Self {
        let len = items.len();
        assert!(len & OWNED == 0);
        let raw = Box::into_raw(items.into_boxed_slice());
        Self {
            // SAFETY: from a `Box`
            ptr: unsafe { NonNull::new_unchecked(raw.cast::<T>()) },
            len: len | OWNED,
            _owns: PhantomData,
        }
    }
}

impl<T> Drop for List<T> {
    fn drop(&mut self) {
        if self.len & OWNED != 0 {
            let len = self.len & !OWNED;
            // SAFETY: made by `From<Vec>` from a `Box<[T]>` of this length
            drop(unsafe {
                Box::from_raw(core::ptr::slice_from_raw_parts_mut(self.ptr.as_ptr(), len))
            });
        }
    }
}

impl<T: Clone> Clone for List<T> {
    fn clone(&self) -> Self {
        if self.len & OWNED != 0 {
            Self::from(self.as_slice().to_vec())
        } else {
            Self {
                ptr: self.ptr,
                len: self.len,
                _owns: PhantomData,
            }
        }
    }
}

impl<T> Deref for List<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        self.as_slice()
    }
}

impl<T: PartialEq> PartialEq for List<T> {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<T: Eq> Eq for List<T> {}

impl<T: fmt::Debug> fmt::Debug for List<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_slice(), f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings() {
        let a = Str::from_static("static");
        let b = Str::from(String::from("owned"));
        assert_eq!(&*a, "static");
        assert_eq!(b, "owned");
        assert_eq!(b.clone(), b);
        assert_eq!(a.clone(), "static");
        assert_eq!(format!("{a} {b:?}"), "static \"owned\"");
        assert_eq!(
            core::mem::size_of::<Option<Str>>(),
            core::mem::size_of::<&str>()
        );
    }

    #[test]
    fn lists() {
        static ITEMS: [Str; 2] = [Str::from_static("x"), Str::from_static("y")];
        let a = List::from_static(&ITEMS);
        let b = List::from(alloc::vec![
            Str::from(String::from("x")),
            Str::from_static("y")
        ]);
        assert_eq!(a, b);
        assert_eq!(b.clone().len(), 2);
        assert!(List::<Str>::default().is_empty());
        assert!(List::<u8>::from(Vec::new()).is_empty());
        let mut c = a.clone();
        c.to_mut()[0] = Str::from_static("z");
        assert_eq!(&*c[0], "z");
        assert_eq!(&*a[0], "x");
        assert_eq!(
            core::mem::size_of::<List<u8>>(),
            core::mem::size_of::<&[u8]>()
        );
    }
}
