//! The LLJIT engine and typed function handles.

use llvm_sys::error::LLVMConsumeError;
use llvm_sys::orc2::LLVMOrcExecutionSessionRef;
use llvm_sys::orc2::lljit::{
    LLVMOrcCreateLLJIT, LLVMOrcDisposeLLJIT, LLVMOrcLLJITAddLLVMIRModule, LLVMOrcLLJITGetExecutionSession,
    LLVMOrcLLJITGetMainJITDylib, LLVMOrcLLJITLookup, LLVMOrcLLJITRef, LLVMOrcOpaqueLLJIT,
};

use super::support::into_result;
use super::{ExecutorAddress, JitDylib, ThreadSafeModule};
use crate::execution_engine::UnsafeFunctionPointer;
use crate::support::{LLVMString, assert_niche, to_c_str};

use std::fmt::{self, Debug, Formatter};
use std::marker::PhantomData;
use std::mem::{size_of, transmute_copy};
use std::ptr::{self, NonNull};

/// A pre-assembled ORC JIT: object layer, compiler, IR transform layer, and a main
/// [`JitDylib`].
///
/// See the [module documentation](crate::orc2) for an example. Call
/// [`Target::initialize_native()`](crate::targets::Target::initialize_native) before creating
/// one.
///
/// Neither `Send` nor `Sync`: an `LLJit` created through the C API compiles on the thread that
/// triggers compilation (usually the one calling [`lookup`](Self::lookup)), with a compiler that
/// supports a single compilation thread only.
///
/// ```compile_fail
/// fn assert_send<T: Send>() {}
/// assert_send::<inkwell::orc2::LLJit>();
/// ```
///
/// ```compile_fail
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<inkwell::orc2::LLJit>();
/// ```
pub struct LLJit {
    pub(super) raw: NonNull<LLVMOrcOpaqueLLJIT>,
}
const _: () = assert_niche::<LLJit>();

impl LLJit {
    /// Creates a JIT with default settings: host target, and the platform's default object
    /// linking layer.
    pub fn create() -> Result<Self, LLVMString> {
        let mut raw = ptr::null_mut();
        // A null builder means a default-constructed `LLJITBuilder` (see `LLVMOrcCreateLLJIT`).
        into_result(unsafe { LLVMOrcCreateLLJIT(&mut raw, ptr::null_mut()) })?;
        let raw = NonNull::new(raw).expect("LLVMOrcCreateLLJIT succeeded without a JIT");
        Ok(LLJit { raw })
    }

    pub(super) fn session_raw(&self) -> LLVMOrcExecutionSessionRef {
        unsafe { LLVMOrcLLJITGetExecutionSession(self.raw.as_ptr()) }
    }

    /// Returns the main JITDylib, which modules are typically added to.
    pub fn get_main_jit_dylib(&self) -> JitDylib<'_> {
        unsafe { JitDylib::from_raw(LLVMOrcLLJITGetMainJITDylib(self.raw.as_ptr()), self.session_raw()) }
    }

    /// Adds a module to `jd`. Compilation happens on first lookup of one of its symbols.
    ///
    /// # Errors
    ///
    /// See [`AddIRModuleError`]. If `jd` belongs to a different `LLJit` the module is handed
    /// back inside the error; if LLVM rejects the module, it has consumed it.
    pub fn add_ir_module(&self, jd: &JitDylib<'_>, module: ThreadSafeModule) -> Result<(), AddIRModuleError> {
        // The lifetime only ties `jd` to *an* `LLJit`: two JITs alive at the same time satisfy
        // the same `'jit`, and LLVM does not check that the JITDylib is one of this JIT's.
        if jd.es.as_ptr() != self.session_raw() {
            return Err(AddIRModuleError::JitDylibMismatch { module });
        }
        into_result(unsafe { LLVMOrcLLJITAddLLVMIRModule(self.raw.as_ptr(), jd.raw.as_ptr(), module.into_raw()) })
            .map_err(AddIRModuleError::LLVM)
    }

    /// Looks up `name` (unmangled) in the main JITDylib, compiling whatever is needed, and
    /// returns its address.
    ///
    /// # Errors
    ///
    /// See [`LookupError`].
    pub fn lookup(&self, name: &str) -> Result<ExecutorAddress, LookupError> {
        let name = to_c_str(name);
        let mut address: ExecutorAddress = 0;
        into_result(unsafe { LLVMOrcLLJITLookup(self.raw.as_ptr(), &mut address, name.as_ptr()) })
            .map_err(LookupError::LLVM)?;
        Ok(address)
    }

    /// Looks up a function and returns a typed handle that borrows the JIT.
    ///
    /// # Errors
    ///
    /// See [`GetFunctionError`].
    ///
    /// # Safety
    ///
    /// `F` must match the signature of the JIT'd function.
    pub unsafe fn get_function<F>(&self, name: &str) -> Result<LLJitFunction<'_, F>, GetFunctionError>
    where
        F: UnsafeFunctionPointer,
    {
        let address = self.lookup(name)?;
        if address == 0 {
            return Err(GetFunctionError::NullAddress);
        }
        assert_eq!(
            size_of::<F>(),
            size_of::<usize>(),
            "The type `F` must have the same size as a function pointer"
        );
        Ok(LLJitFunction {
            inner: unsafe { transmute_copy(&(address as usize)) },
            _marker: PhantomData,
        })
    }

    /// Acquires the underlying raw pointer.
    pub fn as_mut_ptr(&self) -> LLVMOrcLLJITRef {
        self.raw.as_ptr()
    }
}

/// Error returned by [`LLJit::add_ir_module`].
#[derive(Debug, thiserror::Error)]
pub enum AddIRModuleError {
    /// The JITDylib belongs to a different `LLJit`. Nothing was added.
    #[error("the JitDylib belongs to a different LLJit")]
    JitDylibMismatch {
        /// The module, handed back to the caller.
        module: ThreadSafeModule,
    },
    /// LLVM rejected the module, e.g. because it defines a symbol the JITDylib already has.
    /// The module has been consumed.
    #[error("{0}")]
    LLVM(LLVMString),
}

/// Error returned by [`LLJit::lookup`].
#[derive(Debug, thiserror::Error)]
pub enum LookupError {
    /// LLVM could not find or materialize the symbol.
    #[error("{0}")]
    LLVM(LLVMString),
}

/// Error returned by [`LLJit::get_function`].
#[derive(Debug, thiserror::Error)]
pub enum GetFunctionError {
    /// The lookup of the function failed.
    #[error(transparent)]
    Lookup(#[from] LookupError),
    /// The symbol's address is null, which a function pointer cannot be.
    #[error("the symbol has a null address")]
    NullAddress,
}

impl Debug for LLJit {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("LLJit").finish_non_exhaustive()
    }
}

impl Drop for LLJit {
    fn drop(&mut self) {
        let err = unsafe { LLVMOrcDisposeLLJIT(self.raw.as_ptr()) };
        // Errors cannot be surfaced from Drop; consume it so it is not leaked.
        if !err.is_null() {
            unsafe { LLVMConsumeError(err) };
        }
    }
}

/// A typed handle to a JIT'd function. Borrows the [`LLJit`] so the code cannot be freed while
/// the handle exists; it does not protect against removing the resources the function lives in.
#[derive(Clone)]
pub struct LLJitFunction<'jit, F> {
    pub(super) inner: F,
    pub(super) _marker: PhantomData<&'jit LLJit>,
}

impl<F: Copy> LLJitFunction<'_, F> {
    /// Returns the raw function pointer, consuming the handle.
    ///
    /// # Safety
    ///
    /// The pointer dangles once the `LLJit` is dropped or the function's resources are removed.
    pub unsafe fn into_raw(self) -> F {
        self.inner
    }

    /// Returns a copy of the raw function pointer.
    ///
    /// # Safety
    ///
    /// Same requirements as [`into_raw`](Self::into_raw).
    pub unsafe fn as_raw(&self) -> F {
        self.inner
    }
}

impl<F> Debug for LLJitFunction<'_, F> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_tuple("LLJitFunction").field(&"<fn>").finish()
    }
}

macro_rules! impl_lljit_function_call {
    (@recurse $first:ident $( , $rest:ident )*) => {
        impl_lljit_function_call!($( $rest ),*);
    };

    (@recurse) => {};

    ($( $param:ident ),*) => {
        impl<Output, $( $param ),*> LLJitFunction<'_, unsafe extern "C" fn($( $param ),*) -> Output> {
            /// Calls the JIT'd function.
            ///
            /// # Safety
            ///
            /// The function must still exist: the `LLJit` is borrowed, but the resources the
            /// function lives in could have been removed.
            #[allow(non_snake_case)]
            #[inline(always)]
            pub unsafe fn call(&self, $( $param: $param ),*) -> Output {
                unsafe { (self.inner)($( $param ),*) }
            }
        }

        impl_lljit_function_call!(@recurse $( $param ),*);
    };
}

impl_lljit_function_call!(A, B, C, D, E, F, G, H, I, J, K, L, M);
