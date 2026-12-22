//! Bindings made here from the XML in `protocol/`.

#[allow(
    dead_code,
    non_camel_case_types,
    unused_imports,
    unused_variables,
    clippy::all,
    clippy::pedantic
)]
pub(crate) mod fake_input {
    use wayland_client;

    pub mod interfaces {
        wayland_scanner::generate_interfaces!("protocol/fake-input.xml");
    }
    use self::interfaces::*;
    wayland_scanner::generate_client_code!("protocol/fake-input.xml");
}
