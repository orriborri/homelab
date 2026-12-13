#!/usr/bin/env bash
# Rebuilds the suggestion model published as release bird-model-v1 (run once, offline).
# tract (pure Rust) cannot run the quantized TFLite model, so it is converted to float ONNX.
set -euo pipefail
d=$(mktemp -d); cd "$d"
base=https://raw.githubusercontent.com/google-coral/test_data/master
curl -sSLO "$base/mobilenet_v2_1.0_224_inat_bird_quant.tflite"
curl -sSLO "$base/inat_bird_labels.txt"
uv venv -q --python 3.12 .venv
uv pip install -q --python .venv/bin/python tf2onnx "tensorflow-cpu==2.17.*" "numpy<2" "onnx<1.18" "ml_dtypes>=0.4,<0.5"
.venv/bin/python -m tf2onnx.convert --tflite mobilenet_v2_1.0_224_inat_bird_quant.tflite --dequantize --opset 13 --output bird_float.onnx
sha256sum bird_float.onnx inat_bird_labels.txt
echo "upload: gh release create bird-model-vN --repo orriborri/homelab $d/bird_float.onnx $d/inat_bird_labels.txt"
