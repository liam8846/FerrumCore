//! FerrumCore 本機伺服器。預設只組裝健康端點，業務模組明確選配。
#![forbid(unsafe_code)]

use std::process::ExitCode;

use ferrum_http::Application;

#[cfg(feature = "example")]
mod example;

fn main() -> ExitCode {
    ferrum_http::bootstrap(env!("CARGO_CRATE_NAME"), || {
        let application = Application::default();
        #[cfg(feature = "example")]
        let application = example::register(application)?;
        Ok(application)
    })
}
