# Fetches the speech models and the engine from their official places and checks them.
#   parakeet    NVIDIA Parakeet Unified EN 0.6B, NVIDIA Open Model License: the text you get. T3 Code's own copy is used if it is there.
#   engine      transcribe.cpp 0.6.0, MIT: runs it on the graphics card
#   live-480ms  NVIDIA streaming fast conformer, CC-BY-4.0: the words in the pill
#   final       NVIDIA Parakeet 110M, CC-BY-4.0: the draft, if the good text isn't ready in time
#   silero vad  MIT: where somebody speaks
$ErrorActionPreference = 'Stop'
$m = "$PSScriptRoot\models"; $dl = "$m\download"; $sherpa = 'https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models'
mkdir $dl, "$m\live-480ms", "$m\final", "$m\parakeet", "$PSScriptRoot\engine\licenses" -Force | Out-Null
function Get-Checked($name, $url, $sum) {
  curl.exe -fsSL -o "$dl\$name" $url
  if ((Get-FileHash "$dl\$name").Hash -ne $sum) { throw "$name is not the file it should be" }
  if ($name -match '\.(bz2|tgz)$') { mkdir "$dl\$name.d" -Force | Out-Null; tar -xf "$dl\$name" -C "$dl\$name.d" }
}
Get-Checked live.tar.bz2 "$sherpa/sherpa-onnx-nemo-streaming-fast-conformer-transducer-en-480ms-int8.tar.bz2" 'da93061cbf7b708b6b65976f70b29f519be29df750d8cdcabf98c65645930f13'
Get-Checked final.tar.bz2 "$sherpa/sherpa-onnx-nemo-parakeet_tdt_transducer_110m-en-36000-int8.tar.bz2" 'f628312e9fdf8686374cb01a69425c41732529d540860311f16f37cbc32cfe9b'
Get-Checked silero_vad.onnx "$sherpa/silero_vad.onnx" '9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6'
Get-Checked engine.tgz 'https://registry.npmjs.org/@transcribe-cpp/win32-x64-cpu-vulkan/-/win32-x64-cpu-vulkan-0.6.0.tgz' 'bcd2bbfd93ea881e388c49965fc43f89d003d25d03bb1de6c1965e9d8119502c'
Get-Checked parakeet-unified-en-0.6b-Q8_0.gguf 'https://huggingface.co/handy-computer/parakeet-unified-en-0.6b-gguf/resolve/7e948f21b7bdbac698d3318db9d350f1096f3b6c/parakeet-unified-en-0.6b-Q8_0.gguf' '4b50b6dd862bf6e346929aaf4f5eaacec003bfa3f56462d6c874b41ef2f38795'
Copy-Item "$dl\live.tar.bz2.d\*\*.onnx", "$dl\live.tar.bz2.d\*\tokens.txt" "$m\live-480ms"
Copy-Item "$dl\final.tar.bz2.d\*\*.onnx", "$dl\final.tar.bz2.d\*\tokens.txt" "$m\final"
Copy-Item "$dl\silero_vad.onnx" $m; Copy-Item "$dl\*.gguf" "$m\parakeet"
Copy-Item "$dl\engine.tgz.d\package\*.dll" "$PSScriptRoot\engine"; Copy-Item "$dl\engine.tgz.d\package\licenses\*" "$PSScriptRoot\engine\licenses"
Remove-Item $dl -Recurse
