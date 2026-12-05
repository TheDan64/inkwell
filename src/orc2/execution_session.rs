//! JITDylibs.

use llvm_sys::orc2::{
    LLVMOrcExecutionSessionRef, LLVMOrcJITDylibRef, LLVMOrcOpaqueExecutionSession, LLVMOrcOpaqueJITDylib,
};

use super::LLJit;
use crate::support::assert_niche;

use std::marker::PhantomData;
use std::ptr::NonNull;

/// A non-owning reference to a JIT dynamic library: a symbol table that code is materialized
/// into. Owned by the execution session and lifetime-bound to the [`LLJit`].
//
// No `Drop`: the execution session owns its JITDylibs and destroys them when it ends (in
// `LLVMOrcDisposeLLJIT`); the C API has no way to dispose of one, and the handle owns nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JitDylib<'jit> {
    pub(super) raw: NonNull<LLVMOrcOpaqueJITDylib>,
    /// The execution session that owns the JITDylib, to reject the handle where another
    /// `LLJit` is expected. The lifetime alone cannot do it: two `LLJit`s alive at the same
    /// time satisfy the same `'jit`, and LLVM does not check (mixing objects of two sessions is
    /// undefined behavior). Stored because the C API has no way to get it from the JITDylib.
    /// The comparison is reliable because `'jit` keeps the session alive, so its address cannot
    /// be reused by another one while the handle exists.
    pub(super) es: NonNull<LLVMOrcOpaqueExecutionSession>,
    pub(super) _marker: PhantomData<&'jit LLJit>,
}

const _: () = assert_niche::<JitDylib<'static>>();

impl<'jit> JitDylib<'jit> {
    /// Wraps a JITDylib of the execution session `es`.
    ///
    /// # Safety
    ///
    /// - `raw` and `es` must be non-null.
    /// - `raw` must be a JITDylib owned by `es`, and `es` the execution session of the
    ///   [`LLJit`] the caller borrows for `'jit`. The JITDylib then lives as long as the handle:
    ///   the session only destroys its JITDylibs when the `LLJit` is dropped.
    pub(super) unsafe fn from_raw(raw: LLVMOrcJITDylibRef, es: LLVMOrcExecutionSessionRef) -> Self {
        debug_assert!(!raw.is_null());
        debug_assert!(!es.is_null());
        // SAFETY: both are non-null, see above.
        let (raw, es) = unsafe { (NonNull::new_unchecked(raw), NonNull::new_unchecked(es)) };
        JitDylib {
            raw,
            es,
            _marker: PhantomData,
        }
    }

    /// Acquires the underlying raw pointer.
    pub fn as_mut_ptr(&self) -> LLVMOrcJITDylibRef {
        self.raw.as_ptr()
    }
}
