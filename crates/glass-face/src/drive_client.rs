//! drive_client: a client for a param-inject/1 drive endpoint
//! (lumen-live2d `drive`, qompassai/lumen).
//!
//! Glass's face surface is observation-only; this module is not
//! part of it. It is a plain client library: it connects to a
//! drive endpoint over WebSocket, claims the consent token the
//! host minted for one `--allow`'d plugin, authenticates with
//! it, and injects parameter values. The host is the authority:
//! every refusal arrives as an `APIError` frame whose `errorID`
//! is surfaced verbatim by [`DriveError::Api`].
//!
//! Wire shape (param-inject/1, `EstateParamInject` 1.0): every
//! frame is `{apiName, apiVersion, requestID, messageType,
//! data}`; responses echo `requestID` and are named
//! `<messageType>Response`, or `APIError` with
//! `data: {errorID, message}`.
//!
//! Bounds: one request in flight at a time, replies are read
//! until the matching text frame arrives; no persistence, no
//! config files, no retries.

use std::fmt;
use std::net::TcpStream;

use serde_json::{json, Map, Value};
use tungstenite::client::IntoClientRequest;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{connect, Message, WebSocket};

/// The API name every param-inject/1 envelope carries.
pub const API_NAME: &str = "EstateParamInject";
/// The API version every param-inject/1 envelope carries.
pub const API_VERSION: &str = "1.0";

/// One failure of a drive exchange. `Api` is a refusal the
/// server named: `error_id` is the server's `errorID` verbatim
/// (e.g. `not_authenticated`, `parameter_unknown`).
#[derive(Debug)]
pub enum DriveError {
    /// The server answered `APIError` with this `errorID`.
    Api { error_id: String, message: String },
    /// The frame was not a well-formed param-inject/1 envelope.
    Malformed(String),
    /// Transport failure (connect, send, receive, close).
    Transport(String),
}

impl fmt::Display for DriveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DriveError::Api { error_id, message } => {
                write!(f, "APIError {error_id}: {message}")
            }
            DriveError::Malformed(why) => write!(f, "malformed frame: {why}"),
            DriveError::Transport(why) => write!(f, "transport: {why}"),
        }
    }
}

impl std::error::Error for DriveError {}

/// Builds one request envelope: `{apiName, apiVersion,
/// requestID, messageType, data}`.
pub fn envelope(request_id: &str, message_type: &str, data: Value) -> Value {
    let mut object = Map::new();
    object.insert("apiName".to_string(), json!(API_NAME));
    object.insert("apiVersion".to_string(), json!(API_VERSION));
    object.insert("requestID".to_string(), json!(request_id));
    object.insert("messageType".to_string(), json!(message_type));
    object.insert("data".to_string(), data);
    Value::Object(object)
}

/// Builds the `InjectParameterDataRequest` envelope for one
/// batch of values. `mode` is `set` or `add`; `weight`, when
/// given, applies to every value in the batch.
pub fn inject_frame(
    request_id: &str,
    values: &[(String, f64)],
    mode: &str,
    weight: Option<f64>,
) -> Value {
    let entries: Vec<Value> = values
        .iter()
        .map(|(id, value)| {
            let mut entry = json!({"id": id, "value": value});
            if let Some(w) = weight {
                entry["weight"] = json!(w);
            }
            entry
        })
        .collect();
    envelope(
        request_id,
        "InjectParameterDataRequest",
        json!({"mode": mode, "values": entries}),
    )
}

/// Parses one text frame into an envelope. Malformed input is
/// a named error, never a panic.
pub fn decode_frame(text: &str) -> Result<Value, DriveError> {
    let value: Value =
        serde_json::from_str(text).map_err(|e| DriveError::Malformed(format!("not JSON: {e}")))?;
    if value.get("messageType").and_then(Value::as_str).is_none() {
        return Err(DriveError::Malformed("missing messageType".to_string()));
    }
    Ok(value)
}

/// Maps a response frame to its data payload, or to the
/// refusal it carries: an `APIError` frame becomes
/// [`DriveError::Api`] with the server's `errorID` verbatim.
pub fn check(frame: &Value) -> Result<&Value, DriveError> {
    if frame.get("messageType").and_then(Value::as_str) == Some("APIError") {
        let data = frame.get("data").cloned().unwrap_or(Value::Null);
        let error_id = data
            .get("errorID")
            .and_then(Value::as_str)
            .unwrap_or("unknown_error")
            .to_string();
        let message = data
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        return Err(DriveError::Api { error_id, message });
    }
    Ok(frame.get("data").unwrap_or(&Value::Null))
}

/// A connected param-inject/1 client. One request in flight;
/// request IDs are a simple counter (`glass-drive-<n>`).
pub struct DriveClient {
    socket: WebSocket<MaybeTlsStream<TcpStream>>,
    next_id: u64,
}

impl DriveClient {
    /// Connects to the drive endpoint at `host:port`.
    pub fn connect(host: &str, port: u16) -> Result<DriveClient, DriveError> {
        let url = format!("ws://{host}:{port}/");
        let request = url
            .into_client_request()
            .map_err(|e| DriveError::Transport(format!("bad address {host}:{port}: {e}")))?;
        let (socket, _response) = connect(request)
            .map_err(|e| DriveError::Transport(format!("connect {host}:{port}: {e}")))?;
        Ok(DriveClient { socket, next_id: 1 })
    }

    fn next_request_id(&mut self) -> String {
        let id = format!("glass-drive-{}", self.next_id);
        self.next_id += 1;
        id
    }

    /// Sends one request envelope and returns the response
    /// envelope (checked: an `APIError` response is `Err`).
    /// The raw response is also handed to `observe` before the
    /// check, so a caller can print every frame it receives.
    pub fn request(
        &mut self,
        message_type: &str,
        data: Value,
        observe: &mut dyn FnMut(&Value),
    ) -> Result<Value, DriveError> {
        let id = self.next_request_id();
        let frame = envelope(&id, message_type, data);
        self.socket
            .send(Message::Text(frame.to_string().into()))
            .map_err(|e| DriveError::Transport(format!("send: {e}")))?;
        let response = self.read_frame()?;
        observe(&response);
        check(&response)?;
        Ok(response)
    }

    fn read_frame(&mut self) -> Result<Value, DriveError> {
        loop {
            match self.socket.read() {
                Ok(Message::Text(text)) => return decode_frame(&text),
                Ok(Message::Ping(payload)) => {
                    self.socket
                        .send(Message::Pong(payload))
                        .map_err(|e| DriveError::Transport(format!("pong: {e}")))?;
                }
                Ok(Message::Close(_)) => {
                    return Err(DriveError::Transport("server closed the connection".into()));
                }
                Ok(_) => continue,
                Err(e) => return Err(DriveError::Transport(format!("receive: {e}"))),
            }
        }
    }

    /// Claims the token the host minted for `plugin` (the host
    /// issues it exactly once) and returns it.
    pub fn claim_token(
        &mut self,
        plugin: &str,
        observe: &mut dyn FnMut(&Value),
    ) -> Result<String, DriveError> {
        let response = self.request(
            "AuthenticationTokenRequest",
            json!({"pluginName": plugin}),
            observe,
        )?;
        response
            .get("data")
            .and_then(|d| d.get("authenticationToken"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| DriveError::Malformed("token response carries no token".into()))
    }

    /// Authenticates this session with a claimed token.
    pub fn authenticate(
        &mut self,
        token: &str,
        observe: &mut dyn FnMut(&Value),
    ) -> Result<Value, DriveError> {
        self.request(
            "AuthenticationRequest",
            json!({"authenticationToken": token}),
            observe,
        )
    }

    /// Injects one batch of parameter values (`set` or `add`).
    pub fn inject(
        &mut self,
        values: &[(String, f64)],
        mode: &str,
        weight: Option<f64>,
        observe: &mut dyn FnMut(&Value),
    ) -> Result<Value, DriveError> {
        let id = self.next_request_id();
        let frame = inject_frame(&id, values, mode, weight);
        self.socket
            .send(Message::Text(frame.to_string().into()))
            .map_err(|e| DriveError::Transport(format!("send: {e}")))?;
        let response = self.read_frame()?;
        observe(&response);
        check(&response)?;
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_carries_the_protocol_fields() {
        let frame = envelope("r1", "ParameterListRequest", json!({}));
        assert_eq!(frame["apiName"], "EstateParamInject");
        assert_eq!(frame["apiVersion"], "1.0");
        assert_eq!(frame["requestID"], "r1");
        assert_eq!(frame["messageType"], "ParameterListRequest");
    }

    #[test]
    fn inject_frame_shapes_values_and_weight() {
        let frame = inject_frame("r2", &[("ParamAngleX".to_string(), 15.0)], "set", Some(0.5));
        assert_eq!(frame["messageType"], "InjectParameterDataRequest");
        assert_eq!(frame["data"]["mode"], "set");
        assert_eq!(frame["data"]["values"][0]["id"], "ParamAngleX");
        assert_eq!(frame["data"]["values"][0]["value"], 15.0);
        assert_eq!(frame["data"]["values"][0]["weight"], 0.5);
        let bare = inject_frame("r3", &[("ParamAngleX".to_string(), 1.0)], "add", None);
        assert!(bare["data"]["values"][0].get("weight").is_none());
    }

    #[test]
    fn refusal_maps_to_the_named_error() {
        let frame = json!({
            "apiName": "EstateParamInject",
            "apiVersion": "1.0",
            "requestID": "r4",
            "messageType": "APIError",
            "data": {"errorID": "parameter_unknown", "message": "unknown parameter 'Nope'"},
        });
        match check(&frame) {
            Err(DriveError::Api { error_id, message }) => {
                assert_eq!(error_id, "parameter_unknown");
                assert!(message.contains("Nope"));
            }
            other => panic!("expected Api refusal, got {other:?}"),
        }
    }

    #[test]
    fn ok_frame_passes_the_check() {
        let frame = json!({
            "messageType": "InjectParameterDataRequestResponse",
            "data": {"injected": true},
        });
        assert_eq!(check(&frame).unwrap()["injected"], true);
    }

    #[test]
    fn malformed_frames_error_without_panic() {
        assert!(matches!(
            decode_frame("not json at all"),
            Err(DriveError::Malformed(_))
        ));
        assert!(matches!(
            decode_frame("{\"data\": {}}"),
            Err(DriveError::Malformed(_))
        ));
        // An APIError with no errorID still maps, never panics.
        let bare = json!({"messageType": "APIError", "data": {}});
        match check(&bare) {
            Err(DriveError::Api { error_id, .. }) => assert_eq!(error_id, "unknown_error"),
            other => panic!("expected Api refusal, got {other:?}"),
        }
    }
}
