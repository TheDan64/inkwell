//! Error conversion shared by the ORC wrappers.

use llvm_sys::error::{LLVMDisposeErrorMessage, LLVMErrorRef, LLVMGetErrorMessage};

use crate::support::LLVMString;

use std::ffi::CStr;

/// Consumes `err` and returns its message.
///
/// `LLVMGetErrorMessage` allocates with `new[]` and must be freed with
/// `LLVMDisposeErrorMessage`, while `LLVMString` frees with `LLVMDisposeMessage` (`free`); copy
/// rather than mixing allocators.
//
// FIXME: this copies the message, i.e. allocates twice. It should be fixed in the whole crate
// with a new owned string type that frees with `LLVMDisposeErrorMessage` (or an `LLVMString`
// that knows its deallocator), used by every `LLVMGetErrorMessage` caller. Elsewhere inkwell
// gets this wrong today: `Module::run_passes` and `FunctionValue::run_passes` wrap the message
// in an `LLVMString`, freeing `new[]` memory with `free()`, and `execution_engine.rs` leaks it
// (see its own FIXME). Not done here because it changes code outside ORC; a separate PR.
pub(super) unsafe fn error_message(err: LLVMErrorRef) -> LLVMString {
    unsafe {
        let message = LLVMGetErrorMessage(err);
        let copy = LLVMString::create_from_c_str(CStr::from_ptr(message));
        LLVMDisposeErrorMessage(message);
        copy
    }
}

/// Converts an `LLVMErrorRef` into a `Result`, consuming the error.
pub(super) fn into_result(err: LLVMErrorRef) -> Result<(), LLVMString> {
    if err.is_null() {
        Ok(())
    } else {
        Err(unsafe { error_message(err) })
    }
}
