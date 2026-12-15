mod app;

use app::App;
use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Algorithm, Argon2, Params, Version,
};
use leptos::prelude::*;
use wasm_bindgen::prelude::*;

fn register_web_crypto() {
    let Some(window) = web_sys::window() else {
        return;
    };
    let obj = js_sys::Object::new();

    let verify_cb = Closure::wrap(Box::new(|plain: String, hash: String| -> bool {
        let Ok(parsed) = PasswordHash::new(&hash) else {
            return false;
        };
        Argon2::default()
            .verify_password(plain.as_bytes(), &parsed)
            .is_ok()
    }) as Box<dyn Fn(String, String) -> bool>);

    let hash_cb = Closure::wrap(Box::new(|plain: String| -> String {
        let mut bytes = [0u8; 16];
        let _ = getrandom::getrandom(&mut bytes);
        let salt = SaltString::encode_b64(&bytes)
            .unwrap_or_else(|_| SaltString::from_b64("bmRpbWJlbGVudGVzYWx0").unwrap());
        let params = Params::new(4096, 1, 1, None).unwrap_or_default();
        let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        argon2
            .hash_password(plain.as_bytes(), &salt)
            .map(|h| h.to_string())
            .unwrap_or_default()
    }) as Box<dyn Fn(String) -> String>);

    let _ = js_sys::Reflect::set(
        &obj,
        &JsValue::from_str("verifyPassword"),
        verify_cb.as_ref(),
    );
    let _ = js_sys::Reflect::set(&obj, &JsValue::from_str("hashPassword"), hash_cb.as_ref());
    let _ = js_sys::Reflect::set(
        &window,
        &JsValue::from_str("__NDIMBELENTE_CRYPTO__"),
        &obj,
    );
    verify_cb.forget();
    hash_cb.forget();
}

fn main() {
    console_error_panic_hook::set_once();
    register_web_crypto();
    mount_to_body(|| {
        view! {
            <App />
        }
    });
}
