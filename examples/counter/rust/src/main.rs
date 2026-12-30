//! Minimal Rust FFI host loading the `counter_demo` Blood cdylib via `blood-bridge`.

#[allow(
    dead_code,
    reason = "generated protocol includes both client and server codecs"
)]
mod protocol_gen;

use std::sync::Arc;

use blood_bridge::{BridgeSession, BridgeTransport, DynamicTransport, RenderTier, Wakeup};
use protocol_gen::{
    IncrementRequest, ModuleEvent, QueryStateRequest, RpcClient, SetLabelRequest, StateReply,
};

fn main() {
    // A library named at run time wins over the one `--features live` built.
    let built = option_env!("BLOOD_MODULE_COUNTER_DEMO").map(str::to_owned);
    let Some(lib_path) = std::env::var("COUNTER_BRIDGE_LIB").ok().or(built) else {
        // Exercise generated codec round-trip even without a built cdylib.
        let sample = StateReply {
            count: 5,
            label: "Launched".to_owned(),
        };
        let encoded = sample.to_bytes();
        assert_eq!(StateReply::from_bytes(&encoded), Some(sample));
        println!(
            "Codec round-trip OK. Use --features live to build counter_demo and run against it."
        );
        return;
    };

    let transport: Arc<dyn BridgeTransport> =
        Arc::new(DynamicTransport::load(&lib_path).expect("load counter_demo cdylib"));
    let mut session = BridgeSession::open(transport, 360.0, 200.0, 1.0, RenderTier::VectorPod, &[])
        .expect("open BridgeSession");

    let mut client = RpcClient::new(&mut session);
    let inc = client
        .increment(&IncrementRequest { delta: 5 })
        .expect("increment RPC");
    assert_eq!(inc.state.count, 5);
    assert_eq!(inc.state.label, "Ready");

    let renamed = client
        .set_label(&SetLabelRequest {
            label: "Launched".to_owned(),
        })
        .expect("set_label RPC");
    assert_eq!(renamed.state.count, 5);
    assert_eq!(renamed.state.label, "Launched");

    let queried = client
        .query_state(&QueryStateRequest {})
        .expect("query_state RPC");
    assert_eq!(queried.state, renamed.state);

    let events: Vec<ModuleEvent> = session
        .drain_events()
        .iter()
        .filter_map(ModuleEvent::decode)
        .collect();
    assert_eq!(
        events.len(),
        2,
        "expected 2 CountChanged events, got {events:?}"
    );
    let frame = session.frame();
    assert!(!frame.quads.is_empty(), "expected non-empty POD quads");
    assert!(!frame.runs.is_empty(), "expected non-empty POD text runs");
    assert_eq!(frame.slots.len(), 1, "expected 1 NativeSlot");
    assert_eq!(session.wakeup(), Wakeup::Idle, "expected idle wakeup");

    println!(
        "counter_demo live OK: count={}, label={:?}, quads={}, runs={}, slots={}, events={}, wakeup={:?}",
        queried.state.count,
        queried.state.label,
        frame.quads.len(),
        frame.runs.len(),
        frame.slots.len(),
        events.len(),
        session.wakeup(),
    );
}

#[cfg(test)]
mod tests {
    use super::protocol_gen::{IncrementRequest, SetLabelRequest, StateReply};

    #[test]
    fn generated_counter_codecs_round_trip() {
        let inc = IncrementRequest { delta: -12 };
        assert_eq!(IncrementRequest::from_bytes(&inc.to_bytes()), Some(inc));
        let lbl = SetLabelRequest {
            label: "Ready — Привіт 🚀".to_owned(),
        };
        assert_eq!(SetLabelRequest::from_bytes(&lbl.to_bytes()), Some(lbl));
        let st = StateReply {
            count: 42,
            label: "OK".to_owned(),
        };
        assert_eq!(StateReply::from_bytes(&st.to_bytes()), Some(st));
    }
}
