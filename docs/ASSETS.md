# MAOS Sovereign Offline Assets Registry

All binary executables, DLLs, ONNX weights, and GGUF model files live outside git and are configured by path + SHA-256 in `sovereign.toml` (copy from `sovereign.example.toml`).

## Verified Stage 0 Assets on Workstation (`Windows x64 / RTX 4060 CUDA 13.5`)

| Asset | Role | Path on Disk | Size (Bytes) | SHA-256 (lowercase hex) |
|---|---|---|---|---|
| `llama-server.exe` | Local GGUF/VLM server (`b12681`, CUDA 13.5, companion DLLs in same dir) | `C:\Users\AMITAKSHYA SUTAR\.gemini\antigravity-cli\brain\41d7717b-cecc-47c6-a77e-bad60e34e167\scratch\stage0\bin\llama\llama-server.exe` | `10240` | `c221a842f44562d305d76d0668a6e5e7592cf9274fcb34d81e8bb06be7ee536c` |
| `pdfium.dll` | Native PDF text/raster engine (`chromium/8179` win-x64) | `C:\Users\AMITAKSHYA SUTAR\.gemini\antigravity-cli\brain\41d7717b-cecc-47c6-a77e-bad60e34e167\scratch\stage0\bin\pdfium\bin\pdfium.dll` | `7849984` | `b9324fe77556753e24443b8ff1d03b39a3aa01ccd6e56e7debb82922438e8965` |
| `pp-ocrv5_mobile_det.onnx` | PaddleOCR PP-OCRv5 text detector (`det_limit_side_len=2200`) | `C:\Users\AMITAKSHYA SUTAR\.cache\maos-models\ocr\pp-ocrv5_mobile_det.onnx` | `4826518` | `1eb7b4f7ab657ebd1c66d5f79bca7497f29768a2e3c15e52daecbba1a8e4a039` |
| `en_pp-ocrv5_mobile_rec.onnx` | PaddleOCR PP-OCRv5 English recognizer | `C:\Users\AMITAKSHYA SUTAR\.cache\maos-models\ocr\en_pp-ocrv5_mobile_rec.onnx` | `7876014` | `8307465d3c9ef2ba4055c3bd0be55aafe11f518630212b7598b70ccb376028ac` |
| `ppocrv5_en_dict.txt` | PP-OCRv5 English character dictionary | `C:\Users\AMITAKSHYA SUTAR\.cache\maos-models\ocr\ppocrv5_en_dict.txt` | `1416` | `e025a66d31f327ba0c232e03f407ae8d105e1e709e7ccb3f408aa778c24e70d6` |
| `Qwen2.5-VL-7B-Instruct-Q4_K_M.gguf` | Vision/P&ID/handwriting model (~7.6 GB total VRAM w/ mmproj) | `C:\Users\AMITAKSHYA SUTAR\.cache\maos-models\gguf\Qwen2.5-VL-7B-Instruct-Q4_K_M.gguf` | `4683072384` | `d16776dcd9a28d42758c2958ed3a752aabf20a305252cd64ff2be72b4a78c503` |
| `mmproj-F16.gguf` | Multimodal projector for `Qwen2.5-VL-7B-Instruct` | `C:\Users\AMITAKSHYA SUTAR\.cache\maos-models\gguf\mmproj-F16.gguf` | `1354163040` | `987dd0733033fb5dd9b124d1ca926ae865572e432384eee7618b2eec3e735e17` |
| `qwen2.5-coder-7b-instruct-q4_k_m.gguf` | Code generation model (~5.3 GB VRAM) | `C:\Users\AMITAKSHYA SUTAR\.cache\maos-models\gguf\qwen2.5-coder-7b-instruct-q4_k_m.gguf` | `4683073536` | `509287f78cb4d4cf6b3843734733b914b2c158e43e22a7f4bf5e963800894d3c` |
| `Qwen2.5-7B-Instruct-Q4_K_M.gguf` | Standalone Reasoning / Tool-calling model (~5.3 GB VRAM) | `C:\Users\AMITAKSHYA SUTAR\.cache\maos-models\gguf\Qwen2.5-7B-Instruct-Q4_K_M.gguf` | `4683074240` | `65b8fcd92af6b4fefa935c625d1ac27ea29dcb6ee14589c55a8f115ceaaa1423` |
| `all-MiniLM-L6-v2` (`model.onnx`) | CPU ONNX MiniLM 384-d KB embedder (enables `hybrid` mode) | `C:\Users\AMITAKSHYA SUTAR\.cache\maos-models\embeddings\all-MiniLM-L6-v2\model.onnx` | `90405214` | `6fd5d72fe4589f189f8ebc006442dbb529bb7ce38f8082112682524616046452` |
| `all-MiniLM-L6-v2` (`tokenizer.json`) | Tokenizer for CPU ONNX MiniLM embedder | `C:\Users\AMITAKSHYA SUTAR\.cache\maos-models\embeddings\all-MiniLM-L6-v2\tokenizer.json` | `466247` | `be50c3628f2bf5bb5e3a7f17b1f74611b2561a3a27eeab05e5aa30f411572037` |
| `mailpit.exe` | Mailpit `v1.34.1` demo mail server (`windows/amd64`; staged into the model pack as `mail/mailpit.exe` via `package-model-pack.ps1 -MailpitBin`) | `C:\maos-sovereign\mail\mailpit.exe` | `29758464` | `1651e3ce0fb6a4c3dea7278da48a07d56bf012f5eefcb63d510c2e44a4b53cf5` |

Upstream Mailpit zip: `https://github.com/axllent/mailpit/releases/download/v1.34.1/mailpit-windows-amd64.zip` (`11348991` bytes, zip SHA-256 `6a562cb4d37d5806fa024e0614de7513e0b132934d47bd9b249bed1ff31eced3`).

## Companion CUDA/llama DLLs
`llama-server.exe` depends on sibling DLLs (`cublas64_13.dll`, `cublasLt64_13.dll`, `cudart64_13.dll`, `ggml-cuda.dll`, `ggml.dll`, `llama.dll`, `mtmd.dll`, etc.) residing in the same directory as `llama-server.exe`.
