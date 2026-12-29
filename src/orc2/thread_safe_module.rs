//! Thread-safe modules: modules owned by ORC, accessed only under their context's lock.

use llvm_sys::error::LLVMErrorRef;
use llvm_sys::orc2::{
    LLVMOrcDisposeThreadSafeModule, LLVMOrcOpaqueThreadSafeModule, LLVMOrcThreadSafeModuleRef,
    LLVMOrcThreadSafeModuleWithModuleDo,
};
use llvm_sys::prelude::LLVMModuleRef;

use crate::module::Module;
use crate::support::assert_niche;

use libc::c_void;
use std::fmt::{self, Debug, Formatter};
use std::mem::ManuallyDrop;
use std::panic::{self, AssertUnwindSafe};
use std::ptr;
use std::ptr::NonNull;
use std::thread;

/// An LLVM module wrapped for thread-safe access by ORC.
///
/// Created via [`ThreadSafeContext::create_thread_safe_module()`](super::ThreadSafeContext::create_thread_safe_module). Owns the module and holds a
/// reference to its context. The module can be inspected or mutated through
/// [`with_module_do()`](Self::with_module_do) until the value is consumed by
/// [`LLJit::add_ir_module()`](super::LLJit::add_ir_module). Can be built on one thread and used on another.
#[derive(PartialEq, Eq)]
pub struct ThreadSafeModule {
    pub(super) raw: NonNull<LLVMOrcOpaqueThreadSafeModule>,
}
const _: () = assert_niche::<ThreadSafeModule>();

// Every access to the module (including its destructor) takes the context's lock, and no
// unlocked handle to the context exists, see `ThreadSafeContext`.
unsafe impl Send for ThreadSafeModule {}
unsafe impl Sync for ThreadSafeModule {}

impl ThreadSafeModule {
    /// Wraps a raw thread-safe module, taking ownership.
    ///
    /// # Safety
    ///
    /// The pointer must be non-null, valid and uniquely owned by the caller.
    pub unsafe fn new(raw: LLVMOrcThreadSafeModuleRef) -> Self {
        debug_assert!(!raw.is_null());
        ThreadSafeModule {
            raw: unsafe { NonNull::new_unchecked(raw) },
        }
    }

    /// Runs `f` with access to the wrapped module, under the context lock.
    ///
    /// The [`Module`] handed to `f` is a borrowed, non-owning view that is valid only for the
    /// duration of the call; nothing derived from it can escape the closure.
    ///
    /// # Panics
    ///
    /// Panics raised inside `f` are propagated to the caller.
    pub fn with_module_do<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&Module<'_>) -> R,
    {
        struct Ctx<F, R> {
            f: Option<F>,
            /// The closure's outcome: its value, or the payload of its panic.
            result: Option<thread::Result<R>>,
        }

        extern "C" fn trampoline<F, R>(ctx: *mut c_void, module: LLVMModuleRef) -> LLVMErrorRef
        where
            F: FnOnce(&Module<'_>) -> R,
        {
            // SAFETY: `ctx` is the `Ctx` passed below, which outlives this synchronous call.
            let ctx = unsafe { &mut *ctx.cast::<Ctx<F, R>>() };
            // Non-owning view: `ManuallyDrop` guarantees `LLVMDisposeModule` never runs.
            let module = ManuallyDrop::new(unsafe { Module::new(module) });
            let f = ctx.f.take().expect("callback invoked twice");
            // A panic must not unwind into LLVM: keep it, it is re-raised once LLVM returned.
            ctx.result = Some(panic::catch_unwind(AssertUnwindSafe(|| f(&module))));
            ptr::null_mut()
        }

        let mut ctx = Ctx {
            f: Some(f),
            result: None,
        };
        let err = unsafe {
            LLVMOrcThreadSafeModuleWithModuleDo(self.raw.as_ptr(), trampoline::<F, R>, (&raw mut ctx).cast())
        };
        // `LLVMOrcThreadSafeModuleWithModuleDo` returns exactly the error the callback returned,
        // and the trampoline always returns success (a panic is kept in `ctx` and re-raised below).
        assert!(
            err.is_null(),
            "LLVMOrcThreadSafeModuleWithModuleDo failed although its callback succeeded"
        );
        match ctx
            .result
            .expect("LLVMOrcThreadSafeModuleWithModuleDo did not invoke the callback")
        {
            Ok(result) => result,
            Err(payload) => panic::resume_unwind(payload),
        }
    }

    /// Acquires the underlying raw pointer.
    pub fn as_mut_ptr(&self) -> LLVMOrcThreadSafeModuleRef {
        self.raw.as_ptr()
    }

    /// Transfers ownership of the raw pointer to the caller (used when handing it to LLVM).
    pub(super) fn into_raw(self) -> LLVMOrcThreadSafeModuleRef {
        ManuallyDrop::new(self).raw.as_ptr()
    }
}

impl Debug for ThreadSafeModule {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("ThreadSafeModule").finish_non_exhaustive()
    }
}

impl Drop for ThreadSafeModule {
    fn drop(&mut self) {
        unsafe { LLVMOrcDisposeThreadSafeModule(self.raw.as_ptr()) }
    }
}
