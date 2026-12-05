//! ORC v2 JIT support: [`LLJit`] and the thread-safe contexts and modules it compiles.
//!
//! ORC (On-Request Compilation) is LLVM's modern JIT infrastructure. It replaces MCJIT
//! ([`crate::execution_engine`]) with a "JIT as a linker" model: code lives in [`JitDylib`]s and
//! is compiled on first lookup.
//!
//! The types here are safe wrappers over the LLVM C API in `llvm-c/Orc.h` and `llvm-c/LLJIT.h`.
//! Ownership transfers are expressed through Rust ownership, callbacks are plain closures, and
//! every reference handed back by ORC is lifetime-bound to the [`LLJit`] it belongs to.
//!
//! # Threads
//!
//! The C API creates an `LLJIT` without compile threads: code is compiled on the thread that
//! triggers it, usually the one calling [`LLJit::lookup`], by a compiler that supports a single
//! compilation thread. [`LLJit`] is therefore neither `Send` nor `Sync`.
//!
//! Modules, on the other hand, can be built on any thread: every access to an LLVM context goes
//! through its lock ([`ThreadSafeContext::with_context_do`],
//! [`ThreadSafeModule::with_module_do`]), which makes [`ThreadSafeContext`] and
//! [`ThreadSafeModule`] `Send + Sync`. Build on worker threads, send the modules to the JIT
//! thread.
//!
//! A panic inside a callback is caught at the FFI boundary and re-raised on the Rust side when
//! control returns from LLVM.
//!
//! # LLVM versions
//!
//! Available with LLVM 18 and newer. The C API has no `withContextDo` before LLVM 24
//! (llvm/llvm-project#232676), so [`ThreadSafeContext`] takes its lock through a private empty
//! module of the context.
//!
//! # Example
//!
//! ```no_run
//! use inkwell::orc2::{LLJit, ThreadSafeContext};
//! use inkwell::targets::{InitializationConfig, Target};
//!
//! Target::initialize_native(&InitializationConfig::default()).unwrap();
//!
//! let tsc = ThreadSafeContext::create();
//! let tsm = tsc.with_context_do(|ctx| {
//!     let module = ctx.create_module("example");
//!     let builder = ctx.create_builder();
//!     // ... build IR ...
//!     tsc.create_thread_safe_module(module).map_err(|e| e.to_string())
//! })?;
//!
//! let lljit = LLJit::create()?;
//! lljit.add_ir_module(&lljit.get_main_jit_dylib(), tsm)?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod execution_session;
mod lljit;
mod support;
mod symbol;
mod thread_safe_context;
mod thread_safe_module;

pub use execution_session::JitDylib;
pub use lljit::{AddIRModuleError, GetFunctionError, LLJit, LLJitFunction, LookupError};
pub use symbol::ExecutorAddress;
pub use thread_safe_context::{ThreadSafeContext, ThreadSafeModuleError};
pub use thread_safe_module::ThreadSafeModule;
