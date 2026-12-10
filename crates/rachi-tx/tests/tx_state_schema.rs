use rachi_agent::output_schema;
use rachi_tx::TxState;

#[test]
fn tx_state_schema() {
    insta::assert_json_snapshot!(output_schema::<TxState>());
}
