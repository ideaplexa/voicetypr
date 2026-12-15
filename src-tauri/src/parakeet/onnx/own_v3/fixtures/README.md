`tdt-argmax.onnx` is an authored 191-byte decoder fixture, not speech, model
weights or an export of Parakeet. It has one F32 input `logits` with shape
`[4, 4]` and one I64 output `tokens` with shape `[4]`. ONNX IR 8, opset 13:
`ArgMax(axis=1, keepdims=0, select_last_index=0)`. The test supplies fixed
scores including a tie and a blank, runs the actual pinned CPU ORT DLL, and
checks both engines' raw token choices and the owned decoder's alignment and
margin bits. It is not a full-model acoustic or transcript test.

SHA-256: `0bf11bf6fa60bde470393a0f3b7ae0ed72ec1ed8120c4820a4990be7703771d5`.
