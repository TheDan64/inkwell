//! JITDylibs.

use llvm_sys::orc2::{LLVMOrcExecutionSessionRef, LLVMOrcJITDylibRef};

use super::LLJit;

use std::marker::PhantomData;

/// A non-owning reference to a JIT dynamic library: a symbol table that code is materialized
/// into. Owned by the execution session and lifetime-bound to the [`LLJit`](super::LLJit).
//
// No `Drop`: the execution session owns its JITDylibs and destroys them when it ends (in
// `LLVMOrcDisposeLLJIT`); the C API has no way to dispose of one, and the handle owns nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JitDylib<'jit> {
    pub(super) raw: LLVMOrcJITDylibRef,
    /// The execution session that owns the JITDylib, to reject the handle where another
    /// `LLJit` is expected. The lifetime alone cannot do it: two `LLJit`s alive at the same
    /// time satisfy the same `'jit`, and LLVM does not check (mixing objects of two sessions is
    /// undefined behavior). Stored because the C API has no way to get it from the JITDylib.
    /// The comparison is reliable because `'jit` keeps the session alive, so its address cannot
    /// be reused by another one while the handle exists.
    pub(super) es: LLVMOrcExecutionSessionRef,
    pub(super) _marker: PhantomData<&'jit LLJit>,
}

impl<'jit> JitDylib<'jit> {
    pub(super) unsafe fn from_raw(raw: LLVMOrcJITDylibRef, es: LLVMOrcExecutionSessionRef) -> Self {
        debug_assert!(!raw.is_null());
        debug_assert!(!es.is_null());
        JitDylib {
            raw,
            es,
            _marker: PhantomData,
        }
    }

    /// Acquires the underlying raw pointer.
    pub fn as_mut_ptr(&self) -> LLVMOrcJITDylibRef {
        self.raw
    }
}
