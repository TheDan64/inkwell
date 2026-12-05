//! ORC2 LLJIT basic usage.
//!
//! Builds two functions with inkwell's IR builder, compiles them through LLJIT, and calls them:
//!
//! - option A, `sum(a, b, c) -> a + b + c`: built inside
//!   [`ThreadSafeContext::with_context_do`], the usual way: create the module, build it, and
//!   wrap it in one locked region;
//! - option B, `product(a, b, c) -> a * b * c`: the module is created (empty) first and built
//!   later through [`ThreadSafeModule::with_module_do`], outside the context closure.
//!
//! IR can only ever be built with the context locked: both closures take the context's lock,
//! and nothing borrowed from the context can leave them.

use inkwell::builder::Builder;
use inkwell::context::ContextRef;
use inkwell::module::Module;
use inkwell::orc2::{LLJit, ThreadSafeContext, ThreadSafeModule};
use inkwell::targets::{InitializationConfig, Target};
use inkwell::values::IntValue;

use std::error::Error;

type TernaryFunc = unsafe extern "C" fn(u64, u64, u64) -> u64;

/// Defines `name(a, b, c) -> combine(combine(a, b), c)` on `u64`s in `module`.
fn define_ternary<'ctx>(
    ctx: &ContextRef<'ctx>,
    module: &Module<'ctx>,
    name: &str,
    combine: impl Fn(&Builder<'ctx>, IntValue<'ctx>, IntValue<'ctx>) -> IntValue<'ctx>,
) {
    let builder = ctx.create_builder();
    let i64_type = ctx.i64_type();
    let fn_type = i64_type.fn_type(&[i64_type.into(), i64_type.into(), i64_type.into()], false);
    let function = module.add_function(name, fn_type, None);
    builder.position_at_end(ctx.append_basic_block(function, "entry"));

    let x = function.get_nth_param(0).unwrap().into_int_value();
    let y = function.get_nth_param(1).unwrap().into_int_value();
    let z = function.get_nth_param(2).unwrap().into_int_value();
    let partial = combine(&builder, x, y);
    let result = combine(&builder, partial, z);
    builder.build_return(Some(&result)).unwrap();
}

fn main() -> Result<(), Box<dyn Error>> {
    Target::initialize_native(&InitializationConfig::default())
        .map_err(|e| format!("Failed to initialize native target: {e}"))?;

    let lljit = LLJit::create()?;
    let main = lljit.get_main_jit_dylib();
    let tsc = ThreadSafeContext::create();

    // Option A: create, build and wrap the module in one locked region; only the
    // ThreadSafeModule leaves the closure.
    let sum_module = tsc.with_context_do(|ctx| {
        let module = ctx.create_module("sum");
        define_ternary(&ctx, &module, "sum", |builder, a, b| {
            builder.build_int_add(a, b, "sum").unwrap()
        });
        tsc.create_thread_safe_module(module).map_err(|e| e.to_string())
    })?;
    lljit.add_ir_module(&main, sum_module)?;

    // Option B: create the module first, wrapping it while still empty ...
    let product_module: ThreadSafeModule = tsc.with_context_do(|ctx| {
        let module = ctx.create_module("product");
        tsc.create_thread_safe_module(module).map_err(|e| e.to_string())
    })?;
    // ... and build it later, outside the context closure. `with_module_do` takes the same lock,
    // and the module's context is reachable from the module for the duration of the call.
    product_module.with_module_do(|module| {
        let ctx = module.get_context();
        define_ternary(&ctx, module, "product", |builder, a, b| {
            builder.build_int_mul(a, b, "product").unwrap()
        });
    });
    lljit.add_ir_module(&main, product_module)?;

    let (x, y, z) = (2u64, 3u64, 4u64);

    let sum = unsafe { lljit.get_function::<TernaryFunc>("sum")? };
    let result = unsafe { sum.call(x, y, z) };
    println!("{x} + {y} + {z} = {result}");
    assert_eq!(result, x + y + z);

    let product = unsafe { lljit.get_function::<TernaryFunc>("product")? };
    let result = unsafe { product.call(x, y, z) };
    println!("{x} * {y} * {z} = {result}");
    assert_eq!(result, x * y * z);

    Ok(())
}
