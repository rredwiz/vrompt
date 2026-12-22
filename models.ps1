# Fetches the speech models from the official sherpa-onnx release and checks them.
# live:  zipformer 20M streaming, Apache-2.0        final: NVIDIA parakeet tdt_ctc 110m, CC-BY-4.0        silero vad: MIT
$base = 'https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models'
$live = 'sherpa-onnx-streaming-zipformer-en-20M-2023-02-17-mobile'; $final = 'sherpa-onnx-nemo-parakeet_tdt_transducer_110m-en-36000-int8'
$sums = @{ "$live.tar.bz2" = '753a5362538539212442efbfb8dd5748db82e35e7deaec5330f49c56e81e40fd'; "$final.tar.bz2" = 'f628312e9fdf8686374cb01a69425c41732529d540860311f16f37cbc32cfe9b'; 'silero_vad.onnx' = '9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6' }
$dl = "$PSScriptRoot\models\download"; mkdir $dl, "$PSScriptRoot\models\live", "$PSScriptRoot\models\final" -Force | Out-Null
foreach ($f in $sums.Keys) {
  curl.exe -sSL -o "$dl\$f" "$base/$f"
  if ((Get-FileHash "$dl\$f").Hash -ne $sums[$f]) { throw "$f is not the file it should be" }
  if ($f -like '*.bz2') { tar -xjf "$dl\$f" -C $dl }
}
Copy-Item "$dl\silero_vad.onnx" "$PSScriptRoot\models"
Copy-Item "$dl\$live\encoder-*.int8.onnx" "$PSScriptRoot\models\live\encoder.int8.onnx"; Copy-Item "$dl\$live\joiner-*.int8.onnx" "$PSScriptRoot\models\live\joiner.int8.onnx"
Copy-Item "$dl\$live\decoder-*.onnx" "$PSScriptRoot\models\live\decoder.onnx"; Copy-Item "$dl\$live\tokens.txt" "$PSScriptRoot\models\live"
Copy-Item "$dl\$final\*.onnx", "$dl\$final\tokens.txt" "$PSScriptRoot\models\final"
Remove-Item $dl -Recurse
