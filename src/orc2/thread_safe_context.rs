//! Thread-safe contexts: the lock-protected `LLVMContext`s modules are built in.

use llvm_sys::error::LLVMErrorRef;
use llvm_sys::orc2::{
    LLVMOrcCreateNewThreadSafeModule, LLVMOrcDisposeThreadSafeContext, LLVMOrcOpaqueThreadSafeContext,
    LLVMOrcThreadSafeContextRef,
};
use llvm_sys::prelude::LLVMContextRef;
// For the lock module, see `ThreadSafeContext::lock_module`.
#[llvm_versions(18..=23)]
use llvm_sys::{
    core::{LLVMGetModuleContext, LLVMModuleCreateWithNameInContext},
    orc2::LLVMOrcThreadSafeModuleWithModuleDo,
    prelude::LLVMModuleRef,
};

use super::ThreadSafeModule;
use crate::context::ContextRef;
use crate::module::Module;
use crate::support::assert_niche;

use libc::c_void;
use std::fmt::{self, Debug, Formatter};
use std::panic::{self, AssertUnwindSafe};
use std::ptr::{self, NonNull};
use std::thread;

/// An ORC thread-safe context: an `LLVMContext` plus the lock and reference count ORC needs to
/// share it between threads and with the JIT.
///
/// Every access goes through the lock, as with LLVM's own `ThreadSafeContext::withContextDo`:
/// [`with_context_do()`](Self::with_context_do) hands the closure a [`ContextRef`] bound to the
/// call, so IR built from it cannot outlive the locked region; only the
/// [`ThreadSafeModule`]s made from it (via
/// [`create_thread_safe_module()`](Self::create_thread_safe_module)) come out. No unlocked
/// handle to the context ever exists, which is what makes this type `Send + Sync` and the
/// modules `Send + Sync`, exactly like their C++ counterparts.
///
/// A context serializes compilation of all its modules. Use one context per module for
/// maximum concurrency, or a shared one to save memory.
///
/// # Example
///
/// ```no_run
/// use inkwell::orc2::ThreadSafeContext;
///
/// let tsc = ThreadSafeContext::create();
/// let tsm = tsc.with_context_do(|ctx| {
///     let module = ctx.create_module("my_mod");
///     // ... build IR ...
///     tsc.create_thread_safe_module(module).unwrap()
/// });
/// ```
#[llvm_versioned_item]
pub struct ThreadSafeContext {
    pub(super) raw: NonNull<LLVMOrcOpaqueThreadSafeContext>,
    /// An empty module of this context. Before LLVM 24 the C API has no `withContextDo`, and
    /// `LLVMOrcThreadSafeModuleWithModuleDo` on a module of the context is the only way it
    /// offers to take the context's lock.
    ///
    /// A `ThreadSafeModule`, so that it disposes itself when the context is dropped.
    #[llvm_versions(18..=23)]
    lock_module: ThreadSafeModule,
}

const _: () = assert_niche::<ThreadSafeContext>();

// All access to the context is serialized through its recursive mutex, see `with_context_do`.
unsafe impl Send for ThreadSafeContext {}
unsafe impl Sync for ThreadSafeContext {}

impl ThreadSafeContext {
    /// Creates a thread-safe context wrapping a fresh `LLVMContext`.
    #[llvm_versions(..21)]
    pub fn create() -> Self {
        unsafe {
            let raw = NonNull::new(llvm_sys::orc2::LLVMOrcCreateNewThreadSafeContext())
                .expect("LLVMOrcCreateNewThreadSafeContext returned null");
            // The context is exclusively ours until this function returns, so the unlocked
            // accessor is sound here. It is used nowhere else.
            let llvm_ctx = llvm_sys::orc2::LLVMOrcThreadSafeContextGetContext(raw.as_ptr());
            assert!(!llvm_ctx.is_null());
            ThreadSafeContext {
                raw,
                lock_module: Self::create_lock_module(raw, llvm_ctx),
            }
        }
    }

    /// Creates a thread-safe context wrapping a fresh `LLVMContext`.
    #[llvm_versions(21..=23)]
    pub fn create() -> Self {
        unsafe {
            let llvm_ctx = llvm_sys::core::LLVMContextCreate();
            assert!(!llvm_ctx.is_null());
            let raw = NonNull::new(llvm_sys::orc2::LLVMOrcCreateNewThreadSafeContextFromLLVMContext(
                llvm_ctx,
            ))
            .expect("LLVMOrcCreateNewThreadSafeContextFromLLVMContext returned null");
            ThreadSafeContext {
                raw,
                lock_module: Self::create_lock_module(raw, llvm_ctx),
            }
        }
    }

    // LLVM 24 (to be enabled once llvm-sys exposes it): no lock module.
    //
    // /// Creates a thread-safe context wrapping a fresh `LLVMContext`.
    // #[llvm_versions(24..)]
    // pub fn create() -> Self {
    //     unsafe {
    //         let llvm_ctx = llvm_sys::core::LLVMContextCreate();
    //         assert!(!llvm_ctx.is_null());
    //         let raw = NonNull::new(llvm_sys::orc2::LLVMOrcCreateNewThreadSafeContextFromLLVMContext(llvm_ctx))
    //             .expect("LLVMOrcCreateNewThreadSafeContextFromLLVMContext returned null");
    //         ThreadSafeContext { raw }
    //     }
    // }

    /// Creates the [`lock_module`](Self::lock_module) of the context `llvm_ctx` wrapped by
    /// `raw`.
    ///
    /// # Safety
    ///
    /// `llvm_ctx` must be the context wrapped by `raw`, not yet shared with anyone.
    #[llvm_versions(18..=23)]
    unsafe fn create_lock_module(
        raw: NonNull<LLVMOrcOpaqueThreadSafeContext>,
        llvm_ctx: LLVMContextRef,
    ) -> ThreadSafeModule {
        unsafe {
            let module = LLVMModuleCreateWithNameInContext(c"".as_ptr(), llvm_ctx);
            assert!(!module.is_null());
            let lock_module = NonNull::new(LLVMOrcCreateNewThreadSafeModule(module, raw.as_ptr()))
                .expect("LLVMOrcCreateNewThreadSafeModule returned null");
            ThreadSafeModule { raw: lock_module }
        }
    }

    /// Runs `f` with the context locked, like LLVM's `ThreadSafeContext::withContextDo`.
    ///
    /// Everything created from the [`ContextRef`] is bound to the closure; wrap finished
    /// modules with [`create_thread_safe_module()`](Self::create_thread_safe_module) to return
    /// them. The lock is recursive: `f` may call back into this context, into the modules, or
    /// into the JIT.
    ///
    /// Nothing borrowed from the context can leave the closure:
    ///
    /// ```compile_fail
    /// use inkwell::orc2::ThreadSafeContext;
    ///
    /// let tsc = ThreadSafeContext::create();
    /// let module = tsc.with_context_do(|ctx| ctx.create_module("escape"));
    /// ```
    ///
    /// That includes attributes, which the context owns as well:
    ///
    /// ```compile_fail
    /// use inkwell::orc2::ThreadSafeContext;
    ///
    /// let tsc = ThreadSafeContext::create();
    /// let attribute = tsc.with_context_do(|ctx| ctx.create_string_attribute("key", "value"));
    /// ```
    ///
    /// # Panics
    ///
    /// Panics raised inside `f` are propagated to the caller.
    //
    // The C API has no `withContextDo` before LLVM 24: the lock is taken through the private
    // `lock_module`, which belongs to the context, so `LLVMOrcThreadSafeModuleWithModuleDo` on
    // it takes the very same lock.
    #[llvm_versions(18..=23)]
    pub fn with_context_do<F, R>(&self, f: F) -> R
    where
        F: FnOnce(ContextRef<'_>) -> R,
    {
        struct Ctx<F, R> {
            f: Option<F>,
            /// The closure's outcome: its value, or the payload of its panic.
            result: Option<thread::Result<R>>,
        }

        extern "C" fn trampoline<F, R>(ctx: *mut c_void, module: LLVMModuleRef) -> LLVMErrorRef
        where
            F: FnOnce(ContextRef<'_>) -> R,
        {
            // SAFETY: `ctx` is the `Ctx` passed below, which outlives this synchronous call.
            let ctx = unsafe { &mut *ctx.cast::<Ctx<F, R>>() };
            let context = unsafe { ContextRef::new(LLVMGetModuleContext(module)) };
            let f = ctx.f.take().expect("callback invoked twice");
            // A panic must not unwind into LLVM: keep it, it is re-raised once LLVM returned.
            ctx.result = Some(panic::catch_unwind(AssertUnwindSafe(|| f(context))));
            ptr::null_mut()
        }

        let mut ctx = Ctx {
            f: Some(f),
            result: None,
        };
        let err = unsafe {
            LLVMOrcThreadSafeModuleWithModuleDo(
                self.lock_module.raw.as_ptr(),
                trampoline::<F, R>,
                (&raw mut ctx).cast(),
            )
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

    // LLVM 24 (to be enabled once llvm-sys exposes it): `LLVMOrcThreadSafeContextWithContextDo`
    // (llvm/llvm-project#232676) takes the lock directly.
    //
    // /// Runs `f` with the context locked, like LLVM's `ThreadSafeContext::withContextDo`.
    // ///
    // /// Everything created from the [`ContextRef`] is bound to the closure; wrap finished
    // /// modules with [`create_thread_safe_module()`](Self::create_thread_safe_module) to return
    // /// them. The lock is recursive: `f` may call back into this context, into the modules, or
    // /// into the JIT.
    // ///
    // /// Nothing borrowed from the context can leave the closure:
    // ///
    // /// ```compile_fail
    // /// use inkwell::orc2::ThreadSafeContext;
    // ///
    // /// let tsc = ThreadSafeContext::create();
    // /// let module = tsc.with_context_do(|ctx| ctx.create_module("escape"));
    // /// ```
    // ///
    // /// That includes attributes, which the context owns as well:
    // ///
    // /// ```compile_fail
    // /// use inkwell::orc2::ThreadSafeContext;
    // ///
    // /// let tsc = ThreadSafeContext::create();
    // /// let attribute = tsc.with_context_do(|ctx| ctx.create_string_attribute("key", "value"));
    // /// ```
    // ///
    // /// # Panics
    // ///
    // /// Panics raised inside `f` are propagated to the caller.
    // #[llvm_versions(24..)]
    // pub fn with_context_do<F, R>(&self, f: F) -> R
    // where
    //     F: FnOnce(ContextRef<'_>) -> R,
    // {
    //     struct Ctx<F, R> {
    //         f: Option<F>,
    //         /// The closure's outcome: its value, or the payload of its panic.
    //         result: Option<thread::Result<R>>,
    //     }
    //
    //     extern "C" fn trampoline<F, R>(ctx: *mut c_void, context: LLVMContextRef) -> LLVMErrorRef
    //     where
    //         F: FnOnce(ContextRef<'_>) -> R,
    //     {
    //         // SAFETY: `ctx` is the `Ctx` passed below, which outlives this synchronous call.
    //         let ctx = unsafe { &mut *ctx.cast::<Ctx<F, R>>() };
    //         let context = unsafe { ContextRef::new(context) };
    //         let f = ctx.f.take().expect("callback invoked twice");
    //         // A panic must not unwind into LLVM: keep it, it is re-raised once LLVM returned.
    //         ctx.result = Some(panic::catch_unwind(AssertUnwindSafe(|| f(context))));
    //         ptr::null_mut()
    //     }
    //
    //     let mut ctx = Ctx {
    //         f: Some(f),
    //         result: None,
    //     };
    //     let err = unsafe {
    //         llvm_sys::orc2::LLVMOrcThreadSafeContextWithContextDo(self.raw.as_ptr(), trampoline::<F, R>, (&raw mut ctx).cast())
    //     };
    //     // `LLVMOrcThreadSafeContextWithContextDo` returns exactly the error the callback
    //     // returned, and the trampoline always returns success (a panic is kept in `ctx` and
    //     // re-raised below).
    //     assert!(
    //         err.is_null(),
    //         "LLVMOrcThreadSafeContextWithContextDo failed although its callback succeeded"
    //     );
    //     match ctx.result.expect("LLVMOrcThreadSafeContextWithContextDo did not invoke the callback") {
    //         Ok(result) => result,
    //         Err(payload) => panic::resume_unwind(payload),
    //     }
    // }

    /// Converts a [`Module`] built inside [`with_context_do()`](Self::with_context_do) into a
    /// [`ThreadSafeModule`], transferring ownership to ORC.
    ///
    /// # Errors
    ///
    /// The module must have been built from *this* context (LLVM does not check; a mismatch
    /// would pair the module with the wrong lock). On failure the module is handed back inside
    /// the error, see [`ThreadSafeModuleError::ContextMismatch`].
    pub fn create_thread_safe_module<'ctx>(
        &self,
        module: Module<'ctx>,
    ) -> Result<ThreadSafeModule, ThreadSafeModuleError<'ctx>> {
        // Identity check only; the pointer is never dereferenced.
        let module_ctx = module.get_context().raw();
        if !self.with_context_do(|ctx| ctx.raw() == module_ctx) {
            return Err(ThreadSafeModuleError::ContextMismatch { module });
        }

        let raw = NonNull::new(unsafe { LLVMOrcCreateNewThreadSafeModule(module.into_raw(), self.raw.as_ptr()) })
            .expect("LLVMOrcCreateNewThreadSafeModule returned null");
        Ok(ThreadSafeModule { raw })
    }

    /// Acquires the underlying raw pointer.
    pub fn as_mut_ptr(&self) -> LLVMOrcThreadSafeContextRef {
        self.raw.as_ptr()
    }
}

impl Drop for ThreadSafeContext {
    fn drop(&mut self) {
        // Up to LLVM 23 the `lock_module` field disposes itself right after. The order does
        // not matter: the module holds its own reference to the context.
        unsafe { LLVMOrcDisposeThreadSafeContext(self.raw.as_ptr()) }
    }
}

impl Debug for ThreadSafeContext {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("ThreadSafeContext").finish_non_exhaustive()
    }
}

/// Error returned by [`ThreadSafeContext::create_thread_safe_module()`].
#[derive(Debug, thiserror::Error)]
pub enum ThreadSafeModuleError<'ctx> {
    /// The module was created from a different context than the `ThreadSafeContext`.
    #[error("the module was not created from this ThreadSafeContext")]
    ContextMismatch {
        /// The rejected module, handed back to the caller.
        module: Module<'ctx>,
    },
}
