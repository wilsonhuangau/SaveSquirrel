# 第三方组件与许可证

囤囤鼠（SaveSquirrel）的服务器、同步核心、命令行和系统模块以 [MIT](LICENSE) 发布；Ultrahand 插件（`switch/overlay/`）以 [GPL-2.0](switch/overlay/LICENSE) 发布。感谢下列项目的作者。

### 兼容与参考

| 项目 | 许可证 | 关系 |
|---|---|---|
| [JKSV](https://github.com/J-D-K/JKSV) | GPL-3.0 | 存档 zip 格式与 WebDAV 配置兼容（未复制代码） |
| [titledb](https://github.com/blawar/titledb) | — | 服务器运行时下载的游戏元数据（名称、图标、简介），不随软件分发 |
| NX2Apple / nxnative | — | `.dmsync` 云存档格式兼容 |

### 服务器（`server/`，Rust）

| crate | 许可证 |
|---|---|
| [axum](https://github.com/tokio-rs/axum)、[tokio](https://tokio.rs)、[tokio-util](https://tokio.rs)、[tracing](https://github.com/tokio-rs/tracing)、[bytes](https://github.com/tokio-rs/bytes) | MIT |
| [http](https://github.com/hyperium/http)、[http-body-util](https://github.com/hyperium/http-body)、[reqwest](https://github.com/seanmonstar/reqwest)（rustls） | MIT 或 Apache-2.0 |
| [dav-server](https://github.com/messense/dav-server-rs) | Apache-2.0 |
| [argon2](https://github.com/RustCrypto/password-hashes)、[sha2](https://github.com/RustCrypto/hashes)（RustCrypto） | MIT 或 Apache-2.0 |
| [serde](https://serde.rs)、[serde_json](https://github.com/serde-rs/json)、[chrono](https://github.com/chronotope/chrono)、[base64](https://github.com/marshallpierce/rust-base64)、[percent-encoding](https://github.com/servo/rust-url)、[futures-util](https://github.com/rust-lang/futures-rs)、[roxmltree](https://github.com/RazrFalcon/roxmltree) | MIT 或 Apache-2.0 |
| [zip](https://github.com/zip-rs/zip2) | MIT |

完整的依赖树（含间接依赖）可用 `cargo tree` 或 [`cargo about`](https://github.com/EmbarkStudios/cargo-about) 生成。

### 同步核心（`core/`）与命令行（`cli/`）

| crate | 许可证 |
|---|---|
| [serde](https://serde.rs)、[serde_json](https://github.com/serde-rs/json)、[sha2](https://github.com/RustCrypto/hashes)、[crc32fast](https://github.com/srijs/rust-crc32fast) | MIT 或 Apache-2.0 |
| [miniz_oxide](https://github.com/Frommi/miniz_oxide) | MIT 或 Zlib 或 Apache-2.0 |

### Switch 端

| 组件 | 许可证 | 用途 |
|---|---|---|
| [libnx](https://github.com/switchbrew/libnx) | ISC | 系统模块与插件的系统接口 |
| [stb_truetype](https://github.com/nothings/stb)（`switch/sysmodule/vendor/`） | MIT / 公有领域 | 系统模块弹窗文字 |
| [libultrahand / libtesla](https://github.com/ppkantorski/libultrahand) v2.5.4（`switch/overlay/lib/libultrahand/`，见其 `VENDORED.md`） | GPL-2.0（部分素材 CC BY 4.0） | Ultrahand 插件界面 |
| [curl](https://curl.se)、[Mbed TLS](https://github.com/Mbed-TLS/mbedtls) 2.28、[zlib](https://zlib.net)、minizip（devkitPro portlibs） | curl / Apache-2.0 / zlib / zlib | 插件的在线更新与崩溃报告 |
| [Mozilla CA 证书列表](https://curl.se/docs/caextract.html)（`switch/overlay/source/cacert_pem.hpp`） | MPL-2.0 | HTTPS 证书校验 |

### 网页后台（`server/web/`）

纯手写 HTML / CSS / JavaScript 与 SVG 图表，没有第三方前端库。

各组件的完整许可证文本见其项目主页或本仓库中随附的文件。如有遗漏，欢迎提 Issue。
