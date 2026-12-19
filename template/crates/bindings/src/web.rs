//! The web front end: the bridge for TypeScript (feature `web`).
//!
//! Built for `wasm32-unknown-unknown` with `--no-default-features --features web`;
//! `wasm-bindgen` then generates the JavaScript glue and `zdack_app.d.ts`, which declares
//! [`WebApp`] and, from `tsify`, every record and enum of the protocol as TypeScript. The
//! TypeScript shell compiles against those declarations, so a protocol change it does not
//! follow fails its type check (`references/shell-web.md`).
//!
//! Values cross as plain JavaScript objects: enums with data as unions tagged by `type`,
//! fields in camelCase, `Option` as `undefined`, and the 64-bit request IDs as `bigint`, so no ID
//! is ever rounded.

use crate::{Bridge, UiEvent};
use serde::Serialize;
use serde_wasm_bindgen::Serializer;
use wasm_bindgen::prelude::{JsError, JsValue, wasm_bindgen};

/// One running app. Create once per page and send it every event.
#[wasm_bindgen]
#[derive(Debug, Default)]
pub struct WebApp {
    bridge: Bridge,
}

#[wasm_bindgen]
impl WebApp {
    /// A fresh app. Send `{ type: "Started" }` next.
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds one event into the core and returns the `Update`: the screen to draw and the
    /// effects to execute.
    ///
    /// # Errors
    /// A shell bug, never a user mistake: `event` is not a `UiEvent`, or it carries a malformed
    /// idempotency key. Nothing changes.
    #[wasm_bindgen(unchecked_return_type = "Update")]
    pub fn dispatch(
        &mut self,
        #[wasm_bindgen(unchecked_param_type = "UiEvent")] event: JsValue,
    ) -> Result<JsValue, JsError> {
        let event: UiEvent = serde_wasm_bindgen::from_value(event)
            .map_err(|e| JsError::new(&format!("not a UiEvent: {e}")))?;
        let update = self
            .bridge
            .dispatch(event)
            .map_err(|e| JsError::new(&e.to_string()))?;
        to_js(&update)
    }

    /// The current screen.
    ///
    /// # Errors
    /// Only if the screen cannot be represented in JavaScript, which the types rule out.
    #[wasm_bindgen(unchecked_return_type = "Screen")]
    pub fn screen(&self) -> Result<JsValue, JsError> {
        to_js(&self.bridge.screen())
    }
}

/// Writes `value` as the TypeScript declarations describe it.
fn to_js<T: Serialize>(value: &T) -> Result<JsValue, JsError> {
    let as_declared = Serializer::new().serialize_large_number_types_as_bigints(true);
    value
        .serialize(&as_declared)
        .map_err(|e| JsError::new(&format!("cannot represent the value: {e}")))
}
