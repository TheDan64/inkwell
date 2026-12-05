use inkwell::context::ContextRef;
use inkwell::module::Module;
use inkwell::orc2::{AddIRModuleError, LLJit, LookupError, ThreadSafeContext, ThreadSafeModule, ThreadSafeModuleError};
use inkwell::targets::{InitializationConfig, Target};

use std::panic::{AssertUnwindSafe, catch_unwind};

type SumFunc = unsafe extern "C" fn(u64, u64, u64) -> u64;
type Thunk = unsafe extern "C" fn() -> u64;

fn init() {
    Target::initialize_native(&InitializationConfig::default()).unwrap();
}
/// Builds `name() -> value` into `module`.
fn build_const<'ctx>(ctx: &ContextRef<'ctx>, module: &Module<'ctx>, name: &str, value: u64) {
    let i64_type = ctx.i64_type();
    let function = module.add_function(name, i64_type.fn_type(&[], false), None);
    let bb = ctx.append_basic_block(function, "entry");
    let builder = ctx.create_builder();
    builder.position_at_end(bb);
    builder.build_return(Some(&i64_type.const_int(value, false))).unwrap();
}

/// Builds a module named `name` with `build` under the context lock and wraps it.
fn tsm_with(
    tsc: &ThreadSafeContext,
    name: &str,
    build: impl for<'c> FnOnce(&ContextRef<'c>, &Module<'c>),
) -> ThreadSafeModule {
    tsc.with_context_do(|ctx| {
        let module = ctx.create_module(name);
        build(&ctx, &module);
        tsc.create_thread_safe_module(module).unwrap()
    })
}

fn const_module(tsc: &ThreadSafeContext, module_name: &str, fn_name: &str, value: u64) -> ThreadSafeModule {
    tsm_with(tsc, module_name, |ctx, module| build_const(ctx, module, fn_name, value))
}

#[test]
fn test_lljit_sum() {
    init();

    let tsc = ThreadSafeContext::create();
    let tsm = tsm_with(&tsc, "test_sum", |ctx, module| {
        let builder = ctx.create_builder();
        let i64_type = ctx.i64_type();
        let fn_type = i64_type.fn_type(&[i64_type.into(), i64_type.into(), i64_type.into()], false);
        let function = module.add_function("sum", fn_type, None);
        let bb = ctx.append_basic_block(function, "entry");

        builder.position_at_end(bb);
        let x = function.get_nth_param(0).unwrap().into_int_value();
        let y = function.get_nth_param(1).unwrap().into_int_value();
        let z = function.get_nth_param(2).unwrap().into_int_value();
        let sum = builder.build_int_add(x, y, "sum").unwrap();
        let sum = builder.build_int_add(sum, z, "sum").unwrap();
        builder.build_return(Some(&sum)).unwrap();
    });

    let lljit = LLJit::create().unwrap();
    lljit.add_ir_module(&lljit.get_main_jit_dylib(), tsm).unwrap();

    let sum_fn = unsafe { lljit.get_function::<SumFunc>("sum").unwrap() };
    unsafe {
        assert_eq!(sum_fn.call(1, 2, 3), 6);
        assert_eq!(sum_fn.call(0, 0, 0), 0);
        assert_eq!(sum_fn.call(100, 200, 300), 600);
    }
}

#[test]
fn test_lljit_lookup_missing_symbol() {
    init();

    let lljit = LLJit::create().unwrap();
    let err = lljit.lookup("nonexistent_symbol").unwrap_err();
    assert!(err.to_string().contains("nonexistent_symbol"), "{err}");
}

#[test]
fn test_with_module_do_reads_module() {
    let tsc = ThreadSafeContext::create();
    let tsm = tsm_with(&tsc, "inspect_me", |ctx, module| {
        module.add_function("f", ctx.void_type().fn_type(&[], false), None);
    });

    let (name, has_f, has_g) = tsm.with_module_do(|m| {
        (
            m.get_name().to_str().unwrap().to_owned(),
            m.get_function("f").is_some(),
            m.get_function("g").is_some(),
        )
    });
    assert_eq!(name, "inspect_me");
    assert!(has_f);
    assert!(!has_g);
}

#[test]
fn test_with_module_do_mutation_is_compiled() {
    init();

    let tsc = ThreadSafeContext::create();
    let tsm = tsm_with(&tsc, "mutate_me", |_, _| {});

    // Add `forty_two() -> i64` to the module *after* wrapping it.
    tsm.with_module_do(|m| build_const(&m.get_context(), m, "forty_two", 42));

    let lljit = LLJit::create().unwrap();
    lljit.add_ir_module(&lljit.get_main_jit_dylib(), tsm).unwrap();
    assert_eq!(unsafe { lljit.get_function::<Thunk>("forty_two").unwrap().call() }, 42);
}

#[test]
fn test_with_module_do_propagates_panic() {
    let tsc = ThreadSafeContext::create();
    let tsm = tsm_with(&tsc, "panicky", |_, _| {});

    let result = catch_unwind(AssertUnwindSafe(|| {
        tsm.with_module_do(|_| -> () { panic!("boom") });
    }));
    let payload = result.expect_err("panic should propagate");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"boom"));

    // The module is still intact afterwards.
    assert!(tsm.with_module_do(|m| m.get_name().to_str() == Ok("panicky")));
}

#[test]
fn test_with_context_do_propagates_panic() {
    let tsc = ThreadSafeContext::create();

    let result = catch_unwind(AssertUnwindSafe(|| {
        tsc.with_context_do(|_| -> () { panic!("boom") });
    }));
    let payload = result.expect_err("panic should propagate");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"boom"));

    // The lock was released: the context is still usable.
    let tsm = tsm_with(&tsc, "after_panic", |_, _| {});
    assert!(tsm.with_module_do(|m| m.get_name().to_str() == Ok("after_panic")));
}

#[test]
fn test_create_thread_safe_module_rejects_wrong_context() {
    let tsc1 = ThreadSafeContext::create();
    let tsc2 = ThreadSafeContext::create();

    tsc1.with_context_do(|ctx1| {
        let module = ctx1.create_module("from_tsc1");

        let err = tsc2
            .create_thread_safe_module(module)
            .expect_err("should reject module from a different context");
        assert_eq!(
            err.to_string(),
            "the module was not created from this ThreadSafeContext"
        );

        // The module is returned back in the Err and wraps fine with its own context.
        let ThreadSafeModuleError::ContextMismatch { module } = err;
        assert!(tsc1.create_thread_safe_module(module).is_ok());
    });
}

#[test]
fn test_thread_safe_types_are_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ThreadSafeContext>();
    assert_send_sync::<ThreadSafeModule>();
}

#[test]
fn test_module_built_on_another_thread() {
    init();

    // One context per module, built on a worker thread, JIT'd on this one.
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let tsc = ThreadSafeContext::create();
        tx.send(const_module(&tsc, "from_worker", "worker_value", 77)).unwrap();
        // The worker's context handle may die before the JIT uses the module.
        drop(tsc);
    });
    let tsm = rx.recv().unwrap();
    worker.join().unwrap();

    let lljit = LLJit::create().unwrap();
    lljit.add_ir_module(&lljit.get_main_jit_dylib(), tsm).unwrap();
    assert_eq!(
        unsafe { lljit.get_function::<Thunk>("worker_value").unwrap().call() },
        77
    );
}

#[test]
fn test_context_shared_between_threads() {
    init();

    // One context shared by several threads: all access is serialized by its lock.
    let tsc = ThreadSafeContext::create();
    let modules: Vec<ThreadSafeModule> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..4u64)
            .map(|i| {
                let tsc = &tsc;
                scope.spawn(move || {
                    let name = format!("shared_{i}");
                    let tsm = const_module(tsc, &name, &name, i);
                    // Mutating through the module on this thread also takes the lock.
                    tsm.with_module_do(|m| assert_eq!(m.get_name().to_str(), Ok(name.as_str())));
                    tsm
                })
            })
            .collect();
        workers.into_iter().map(|w| w.join().unwrap()).collect()
    });

    let lljit = LLJit::create().unwrap();
    let main = lljit.get_main_jit_dylib();
    for tsm in modules {
        lljit.add_ir_module(&main, tsm).unwrap();
    }
    for i in 0..4u64 {
        let f = unsafe { lljit.get_function::<Thunk>(&format!("shared_{i}")).unwrap() };
        assert_eq!(unsafe { f.call() }, i);
    }
    // The context is still usable afterwards, and nested use from inside the lock is fine.
    tsc.with_context_do(|_outer| {
        let tsm = tsc.with_context_do(|ctx| {
            let module = ctx.create_module("nested");
            build_const(&ctx, &module, "nested_value", 9);
            tsc.create_thread_safe_module(module).unwrap()
        });
        lljit.add_ir_module(&main, tsm).unwrap();
    });
    assert_eq!(
        unsafe { lljit.get_function::<Thunk>("nested_value").unwrap().call() },
        9
    );
}

#[test]
fn test_lljit_duplicate_symbol_is_rejected() {
    init();

    let tsc = ThreadSafeContext::create();
    let lljit = LLJit::create().unwrap();
    let main = lljit.get_main_jit_dylib();

    lljit
        .add_ir_module(&main, const_module(&tsc, "first", "dup", 1))
        .unwrap();
    let err = lljit
        .add_ir_module(&main, const_module(&tsc, "second", "dup", 2))
        .unwrap_err();
    assert!(err.to_string().contains("dup"), "{err}");

    assert_eq!(unsafe { lljit.get_function::<Thunk>("dup").unwrap().call() }, 1);
}

#[test]
fn test_lljit_rejects_jit_dylib_of_another_jit() {
    init();

    let tsc = ThreadSafeContext::create();
    let lljit1 = LLJit::create().unwrap();
    let lljit2 = LLJit::create().unwrap();

    let err = lljit2
        .add_ir_module(&lljit1.get_main_jit_dylib(), const_module(&tsc, "m", "f", 1))
        .unwrap_err();
    assert_eq!(err.to_string(), "the JitDylib belongs to a different LLJit");

    // Neither JIT has the symbol ...
    assert!(matches!(lljit1.lookup("f"), Err(LookupError::LLVM(_))));
    assert!(matches!(lljit2.lookup("f"), Err(LookupError::LLVM(_))));
    // ... and the module comes back, to be added where it belongs.
    let AddIRModuleError::JitDylibMismatch { module } = err else {
        panic!("unexpected error: {err}");
    };
    lljit1.add_ir_module(&lljit1.get_main_jit_dylib(), module).unwrap();
    assert_ne!(lljit1.lookup("f").unwrap(), 0);
}
