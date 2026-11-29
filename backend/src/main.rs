//! Package-local startup for the Python plugin's language server and toolchain provider.

mod discovery;
mod inspect;
mod pyrefly;
mod requirements;
mod run;
mod run_targets;
mod type_errors;
mod view;

use lithe_plugin_sdk::Backend;

fn main() {
    let mut backend = Backend::new("python-support-backend");
    let runs = run::Runs::register(&mut backend).expect("run action functions register");
    backend.on_contexts_changed(move |_| {
        runs.sync_reporting();
        Ok(())
    });
    let launch = pyrefly::LaunchResolver::default();
    backend
        .function("pyrefly.resolveLaunch", move |params, context| {
            launch.resolve(params, context)
        })
        .expect("the Pyrefly function ID is valid")
        .function(inspect::FUNCTION, inspect::environment)
        .expect("the inspect function ID is valid")
        .suppress_success_diagnostics(inspect::FUNCTION)
        .expect("the inspect function is registered")
        .toolchain_provider("python", discovery::query)
        .expect("the Python provider ID is valid");
    view::register(&mut backend).expect("the view function is valid");
    std::process::exit(backend.listen());
}
