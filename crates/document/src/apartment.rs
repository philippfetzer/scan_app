//! Windows components need an initialised thread.
use crate::Result;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

/// Keeps the current thread initialised until it is dropped. Cannot move to another thread.
pub struct Apartment(std::marker::PhantomData<std::rc::Rc<()>>);

impl Apartment {
    pub fn enter() -> Result<Self> {
        // SAFETY: only changes the current thread. Fails without effect if it belongs to a window.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
        Ok(Self(std::marker::PhantomData))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balances exactly one successful RoInitialize on this thread.
        unsafe { RoUninitialize() };
    }
}
