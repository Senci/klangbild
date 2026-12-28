# Supplemental notice provenance

These redistribution texts supplement the locked `.crate` archives. They were copied from the sources below; only line endings and trailing whitespace are normalized. The checked-in copies let the notice generator run offline once Cargo has populated its cache.

| Local files | Upstream source |
| --- | --- |
| `accesskit-{MIT,APACHE}` | `LICENSE-MIT` and `LICENSE-APACHE` in AccessKit/accesskit, unchanged between the [accesskit release revision](https://github.com/AccessKit/accesskit/tree/f3026222559c7f5f46d8f25cb7404de68eb149f0) and the [adapter/consumer release revision](https://github.com/AccessKit/accesskit/tree/6d0a5fef47a2b4a4395b8689eb6db9d35874f7f8). The Winit adapter declares Apache-2.0 only. |
| `egui-{MIT,APACHE}` | `LICENSE-MIT` and `LICENSE-APACHE` in [emilk/egui at 4c9460b](https://github.com/emilk/egui/tree/4c9460b644b27168d16fdadf646f4390aab2250f). |
| `cookie-factory-MIT` | [LICENSES/MIT.txt](https://github.com/rust-bakery/cookie-factory/blob/d36b805dbd7dd65f2df947235c5bcc573afe2c76/LICENSES/MIT.txt). |
| `dasp-MIT`, `dasp-APACHE-NOTICE` | `LICENSE-MIT` and `LICENSE-APACHE` in RustAudio/dasp, identical at the [frame revision](https://github.com/RustAudio/dasp/tree/221b81038c528bf3fc364a8ab5cc4b2e52f7dbfc) and [sample revision](https://github.com/RustAudio/dasp/tree/97c3bb9b2363c0b46ac1633858bf1054fd02a980). |
| `profiling-{MIT,APACHE}` | `LICENSE-MIT` and `LICENSE-APACHE` in [aclysma/profiling at 8271551](https://github.com/aclysma/profiling/tree/8271551172eb6fa4cba47369aedd93790c623df9). |
| `Apache-2.0` | [gfx-rs/rspirv LICENSE](https://github.com/gfx-rs/rspirv/blob/8afc3d0ac8e158128cd1410bb2e4b4c26ab11bb4/LICENSE); also the full Apache-2.0 text for dasp. |
| `spirv-headers-LICENSE` | [Khronos SPIRV-Headers LICENSE](https://github.com/KhronosGroup/SPIRV-Headers/blob/vulkan-sdk-1.4.341.0/LICENSE), for the input to SPIR-V code generation. |
| `xcb-COPYING` | [xcb-proto-1.17.0/COPYING](https://github.com/psychon/x11rb/blob/1b73245acc5dce4c4987c80dd7589e7b60af3532/xcb-proto-1.17.0/COPYING), vendored upstream in x11rb for protocol generation. |
| `vulkan-LICENSE`, `vulkan-{MIT,APACHE}`, `vulkan-registry-NOTICE` | `LICENSE.md`, `LICENSES/MIT.txt`, `LICENSES/Apache-2.0.txt`, and the copyright comment from `registry/vk.xml` in [Vulkan-Headers v1.3.281](https://github.com/KhronosGroup/Vulkan-Headers/tree/v1.3.281), for the Vulkan registry input to ash's bindings. |
| `pipewire-COPYING` | [PipeWire 1.6.12 COPYING](https://github.com/PipeWire/pipewire/blob/1.6.12/COPYING), for header-derived bindings and C wrappers. The shared libraries are not shipped with Klangbild. |
