# Aspen callback producer fixture

`producer-callback-request.preserves` is emitted by the independent `kiln-aspen-extension` producer example.

`kiln-adapter-aspen` consumes the static frame and checks `consumer-expected.json` without invoking the producer.

The fixture binds Aspen revision `3fc6b73dbffe105eb9bc6ad5a901c642823772b8`. Regenerate it with:

```console
nix develop path:$PWD -c cargo run -q -p kiln-aspen-extension --example emitcallbackfixture > \
  fixtures/aspen/runtime/3fc6b73dbffe105eb9bc6ad5a901c642823772b8/producer-callback-request.preserves
```

This fixture proves independent producer and consumer agreement only. It does not prove Aspen deployment, provider success, or release eligibility.
