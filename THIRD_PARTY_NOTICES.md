# Third-Party Notices

Pinex is dual-licensed under the MIT License or the Apache License, Version 2.0.
This repository and its optional on-demand runtime downloads include or interact
with the following third-party open-source software and models.

## On-Demand Windows Enhanced OCR Components

On Windows, users may optionally download the enhanced offline PP-OCRv5 Mobile
OCR pack from `Settings -> OCR & Scroll` into `<data_dir>/models/ocr/ppocr-v5/`.
These files are NOT bundled inside the base Pinex binary; they are downloaded
on demand over allowlisted HTTPS mirrors, SHA-256 verified, and loaded only
inside the short-lived `--worker ocr` child process.

### Microsoft ONNX Runtime (`onnxruntime.dll`, `onnxruntime_providers_shared.dll`)

- **Project**: [microsoft/onnxruntime](https://github.com/microsoft/onnxruntime)
- **License**: MIT License
- **Copyright**: Copyright (c) Microsoft Corporation. All rights reserved.
- **Usage**: Dynamically loaded at runtime via `ort` (`load-dynamic`) on Windows
  when the optional PP-OCRv5 ONNX pack is installed.

Permission is hereby granted, free of charge, to any person obtaining a copy of
this software and associated documentation files (the "Software"), to deal in
the Software without restriction, including without limitation the rights to
use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies
of the Software, and to permit persons to whom the Software is furnished to do
so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

### PaddleOCR / RapidOCR PP-OCRv5 Mobile ONNX Models

- **Files**: `ch_PP-OCRv5_det_mobile.onnx`, `ch_PP-OCRv5_rec_mobile.onnx`
- **Upstream Projects**:
  - [PaddlePaddle/PaddleOCR](https://github.com/PaddlePaddle/PaddleOCR)
  - [RapidAI/RapidOCR](https://github.com/RapidAI/RapidOCR)
- **License**: Apache License, Version 2.0
- **Usage**: Optional offline CJK + English text detection and recognition
  models verified by pinned SHA-256 digests in `crates/pinex-ocr/src/ppocr_v5.rs`.

Licensed under the Apache License, Version 2.0 (the "License"); you may not use
these model weights except in compliance with the License. You may obtain a copy
of the License at <https://www.apache.org/licenses/LICENSE-2.0>.

Unless required by applicable law or agreed to in writing, software distributed
under the License is distributed on an "AS IS" BASIS, WITHOUT WARRANTIES OR
CONDITIONS OF ANY KIND, either express or implied. See the License for the
specific language governing permissions and limitations under the License.

## Core Permissive Dependencies

All Rust crates (`Cargo.lock`) and frontend packages (`pnpm-lock.yaml`) used to
build Pinex are licensed under permissive open-source licenses (MIT, Apache-2.0,
BSD-2-Clause, BSD-3-Clause, ISC, Zlib, Unicode-3.0). No GPL, AGPL, or LGPL
dependencies are used. Notable upstream projects include:

- **Tauri v2** (`tauri`, `tauri-plugin-global-shortcut`, `tauri-plugin-updater`) -- MIT OR Apache-2.0
- **tiny-skia** -- BSD-3-Clause
- **cosmic-text** -- MIT OR Apache-2.0
- **rqrr** -- MIT OR Apache-2.0
- **rmcp** (Official Rust MCP SDK) -- MIT
- **clap**, **serde**, **tokio**, **tracing**, **reqwest**, **zip**, **image** -- MIT OR Apache-2.0
- **React**, **Vite**, **Vitest**, **TypeScript** -- MIT / Apache-2.0
