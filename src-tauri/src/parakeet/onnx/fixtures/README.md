`terminate-chain.onnx` is an authored 17,646-byte compute fixture, not speech,
model weights or an export of Parakeet. It has one F32 input `x` with shape
`[512, 512]` and one F32 output. ONNX IR 8, opset 13: 400 repetitions of
`h = Tanh(MatMul(h, x))`, starting from `h = x`. On one thread it runs for
several seconds, so `ort_terminate_stops_a_discarded_run_within_bound` can cancel
it 100 ms in, and checks that the actual pinned CPU ORT DLL stops at its next
node and does not finish.

Generated with the `onnx` Python package:

```python
import onnx
from onnx import helper, TensorProto
N, DEPTH = 512, 400
nodes, prev = [], "x"
for i in range(DEPTH):
    nodes.append(helper.make_node("MatMul", [prev, "x"], [f"m{i}"]))
    nodes.append(helper.make_node("Tanh", [f"m{i}"], [f"h{i}"]))
    prev = f"h{i}"
graph = helper.make_graph(nodes, "terminate-chain",
    [helper.make_tensor_value_info("x", TensorProto.FLOAT, [N, N])],
    [helper.make_tensor_value_info(prev, TensorProto.FLOAT, [N, N])])
model = helper.make_model(graph, opset_imports=[helper.make_opsetid("", 13)], producer_name="voicetypr")
model.ir_version = 8
onnx.save(model, "terminate-chain.onnx")
```

SHA-256: `4db764643dca19f847f40802c5446ce5b4e44a037cc40e4990801d93ce781de0`.
