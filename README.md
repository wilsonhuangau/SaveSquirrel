<p align="center">
  <img src="docs/assets/banner.png" alt="囤囤鼠 SaveSquirrel" width="860">
</p>

<p align="center">
  <a href="https://github.com/wilsonhuangau/SaveSquirrel/releases/latest"><img src="https://img.shields.io/github/v/release/wilsonhuangau/SaveSquirrel?style=flat-square&color=93C2A0&label=%E6%9C%80%E6%96%B0%E7%89%88%E6%9C%AC" alt="最新版本"></a>
  <a href="https://github.com/wilsonhuangau/SaveSquirrel/releases"><img src="https://img.shields.io/github/downloads/wilsonhuangau/SaveSquirrel/total?style=flat-square&color=555&label=%E4%B8%8B%E8%BD%BD" alt="下载量"></a>
  <img src="https://img.shields.io/badge/%E5%B9%B3%E5%8F%B0-Switch%20%2B%20Docker-E60012?style=flat-square" alt="Switch + Docker">
  <a href="LICENSE"><img src="https://img.shields.io/badge/%E8%AE%B8%E5%8F%AF%E8%AF%81-MIT%20%2F%20GPL--2.0-555?style=flat-square" alt="MIT / GPL-2.0"></a>
</p>

<p align="center">
  <b>自己的 Switch 云存档，再加一个像 Steam 一样的游戏库</b><br>
  <a href="https://wilsonhuangau.github.io/SaveSquirrel/">官网</a> ·
  <a href="https://github.com/wilsonhuangau/SaveSquirrel/releases/latest">下载</a> ·
  <a href="#快速开始">快速开始</a> ·
  <a href="CHANGELOG.md">更新日志</a> ·
  <a href="https://github.com/wilsonhuangau/SaveSquirrel/issues">问题反馈</a> ·
  <a href="README.en.md">English</a>
</p>

---

囤囤鼠是一套自托管的 Switch 存档同步系统。服务器跑在你自己的 NAS 或电脑上（Docker），Switch 上装一个系统模块和一个 Ultrahand 插件：退出游戏时自动备份存档，启动游戏时发现别的主机有更新的存档就提示同步。每一次存档都会保留历史版本，可以随时回滚。

网页后台还有一个类似 Steam 的游戏库：自动抓取游戏名称、图标和简介，统计每款游戏的游玩时长，画出每日、每周、每月的图表。一台服务器可以给全家人或朋友使用，各自的主机和存档互不干扰。

囤囤鼠属于 [NX Zoo](https://wilsonhuangau.github.io/nx-zoo/) 系列，同系列还有影视播放器 **影狐**、漫画阅读器 **漫猫** 和飞牛影视客户端 **牛影**。

## 截图

<p align="center">
  <img src="docs/screenshots/library.jpg" width="49%" alt="游戏库">
  <img src="docs/screenshots/stats.jpg" width="49%" alt="统计">
  <img src="docs/screenshots/overview.jpg" width="49%" alt="概览">
  <img src="docs/screenshots/saves.jpg" width="49%" alt="存档">
</p>

<details>
<summary>浅色主题</summary>
<p align="center">
  <img src="docs/screenshots/library-light.jpg" width="49%" alt="游戏库（浅色）">
  <img src="docs/screenshots/overview-light.jpg" width="49%" alt="概览（浅色）">
</p>
</details>

<sub>截图里的数据由 `tools/demo_seed.py` 生成；游戏名称和图标来自 titledb。</sub>

## 功能特性

**存档同步**
- 退出游戏后自动上传存档；启动游戏时如果云端更新，会弹窗询问是否同步，两台主机同时改过还会提示冲突。
- 每个版本都保留，可以在网页或 Switch 插件里查看历史、回滚到任意版本。
- 多台主机通过「互通组」共享存档；按 Switch 用户分开管理。
- 兼容 [JKSV](https://github.com/J-D-K/JKSV)：JKSV 可以通过 WebDAV 直接读写同一份存档。
- 兼容 NX2Apple：Mac / iPhone 上的 nxnative 可以把它当云存档文件夹。

**游戏库与统计**
- 自动从 [titledb](https://github.com/blawar/titledb) 抓取游戏名称、图标、横幅和简介，也会使用主机上报的名称。
- 记录每一次游玩（扣除睡眠时间），断电和离线也不会丢；还会导入主机自带的历史游玩时长。
- 按游戏、互通组、主机或玩家统计，日 / 周 / 月图表、年度热力图、时段和星期分布；可以手动增删记录。
- 收藏夹、隐藏游戏、按收藏夹 / 主机 / 玩家分组。

**多用户服务器**
- 账号系统和管理后台：开放注册 / 仅邀请 / 关闭，存储配额，设备数量限制。
- 网页上生成 6 位配对码，Switch 上输入即可配对；设备可以随时在网页上吊销。

**Switch 端**
- 系统模块开机自动运行，启动 / 退出游戏时弹出提示。
- Ultrahand 插件：查看同步状态、立即同步、暂停、配置服务器和配对，以及 **在线更新**（校验 SHA-256）和 **系统模块崩溃报告**。

## 快速开始

### 1. 部署服务器（Docker）

```bash
git clone https://github.com/wilsonhuangau/SaveSquirrel.git
cd SaveSquirrel
cp .env.example .env        # 设置 SAVESYNC_USER / SAVESYNC_PASS（第一个管理员）
docker compose up -d --build
```

打开 `http://<服务器地址>:8080/`，用 `.env` 里的账号登录。在飞牛 fnOS、群晖等 NAS 上同样可以用 Docker 部署，把 `.env` 里的 `SAVESYNC_DATA_DIR` 改成 NAS 上的共享文件夹即可。公网部署、反向代理和 HTTPS 的说明见 [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md#public-server)。

### 2. 安装 Switch 端

**需要**：已运行 [Atmosphère](https://github.com/Atmosphere-NX/Atmosphere) 和 [Ultrahand Overlay](https://github.com/ppkantorski/Ultrahand-Overlay) 的 Switch。

1. 在 [Releases](https://github.com/wilsonhuangau/SaveSquirrel/releases/latest) 下载 `SaveSquirrel-switch.zip`。
2. 解压到 SD 卡根目录（会放入 `atmosphere/contents/420000000000535A/`、`switch/.overlays/SaveSquirrel.ovl` 和 `config/SaveSquirrel/`），重启主机。
3. 网页后台 **设备 → 添加 Switch**，记下 6 位配对码。
4. Switch 上打开 Ultrahand → **囤囤鼠 → 设置**，填入服务器地址（例如 `192.168.1.10:8080`）和配对码。

以前装过 SaveSyncNX 的话，直接覆盖安装即可：系统模块会把 `/config/SaveSyncNX/` 的配对信息移到 `/config/SaveSquirrel/`，并删掉旧的插件文件。

### 3. 可选：连接 JKSV

网页后台 **连接** 页面有现成的 `webdav.json`，复制到 `sdmc:/config/JKSV/webdav.json` 即可；密码用 **账号 → WebDAV 密码**。

## 常见问题

<details>
<summary><b>Switch 端可以用 https 吗？</b></summary>

现在也支持 https（实验性）：主机通过系统自带的 ssl 服务连接，在插件的「服务器地址」里把端口填成 `443` 即可，需要主机时间正确，证书必须是系统信任的（例如 Let's Encrypt）。也可以继续用 http：给主机单独开一个 http 端口（设置 `SAVESYNC_CONSOLE_URL`），网页仍然走 HTTPS。http 方式下设备令牌是明文传输的，令牌只能访问这个账号，泄露后可以在网页上吊销，条件允许的话建议用 VPN 或局域网连接。
</details>

<details>
<summary><b>存档会被覆盖吗？</b></summary>

不会无声覆盖。每次上传都会生成一个新版本，旧版本保留；两台主机都改过时会提示冲突，由你选择用哪一份。本地存档在被云端替换之前也会先备份到 `sdmc:/config/SaveSquirrel/backups/`。
</details>

<details>
<summary><b>怎么更新 Switch 端？</b></summary>

Ultrahand → 囤囤鼠 → 设置 → **检查更新**，再按一次 A 安装，重启主机后生效。服务器端用 `git pull && docker compose up -d --build` 更新。
</details>

<details>
<summary><b>崩溃报告会上传什么？</b></summary>

系统模块崩溃后，插件的设置页会出现「崩溃报告」。点上传才会发送：版本号、系统版本和 Atmosphère 崩溃报告中的寄存器与调用栈；内存转储会先删掉。报告会公开发布在本仓库的 Issues 里。
</details>

## 项目结构

| 部分 | 目录 | 语言 | 许可证 |
|---|---|---|---|
| 服务器：账号、同步 API、JKSV WebDAV、游戏库、游玩时长、网页后台 | `server/` | Rust (axum) | MIT |
| 同步核心：决策、JKSV zip、HTTP、状态 | `core/` | Rust（Switch 上 no_std） | MIT |
| 桌面命令行 + 端到端自测 | `cli/` | Rust | MIT |
| 系统模块：启动 / 退出提示、弹窗 | `switch/sysmodule/` | C | MIT |
| Ultrahand 插件 | `switch/overlay/` | C++ (libultrahand) | GPL-2.0 |

设计文档：[DESIGN.md](DESIGN.md)；构建、测试和部署细节：[docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)、[switch/README.md](switch/README.md)。

## 致谢

- [JKSV](https://github.com/J-D-K/JKSV)：存档格式与 WebDAV 兼容。
- [titledb](https://github.com/blawar/titledb)：游戏元数据。
- [libultrahand / libtesla](https://github.com/ppkantorski/libultrahand)：Switch 插件界面。
- [axum](https://github.com/tokio-rs/axum)、[tokio](https://tokio.rs)、[dav-server](https://github.com/messense/dav-server-rs) 等 Rust 生态。

完整的第三方库和许可证见 [THIRD_PARTY.md](THIRD_PARTY.md)。

## 免责声明

囤囤鼠只备份和同步你自己主机上的存档，不涉及任何游戏文件。本项目与任天堂没有任何关系，使用自制系统有风险，请自行承担。

## NX Zoo 系列

| | 软件 | 简介 |
|:---:|---|---|
| <img src="https://raw.githubusercontent.com/wilsonhuangau/VidFox/main/docs/assets/logo.png" width="48"> | [**影狐 VidFox**](https://github.com/wilsonhuangau/VidFox) | 动漫、电影、电视剧播放器 |
| <img src="https://raw.githubusercontent.com/wilsonhuangau/Comicat/main/docs/assets/logo.png" width="48"> | [**漫猫 Comicat**](https://github.com/wilsonhuangau/Comicat) | 漫画阅读器 |
| <img src="https://raw.githubusercontent.com/wilsonhuangau/NiuTV/main/docs/assets/logo.png" width="48"> | [**牛影 NiuTV**](https://github.com/wilsonhuangau/NiuTV) | 飞牛影视 fnOS 客户端 |
| <img src="https://raw.githubusercontent.com/wilsonhuangau/SaveSquirrel/main/docs/assets/logo.png" width="48"> | **囤囤鼠 SaveSquirrel** | 自托管云存档与游戏时长统计 |

## 许可证

服务器、同步核心、命令行和系统模块使用 [MIT](LICENSE)；Ultrahand 插件（`switch/overlay/`）链接了 GPL-2.0 的 libultrahand，因此使用 [GPL-2.0](switch/overlay/LICENSE)。
