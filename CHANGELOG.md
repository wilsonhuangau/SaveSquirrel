# 更新日志

本项目的所有重要变更都记录在这里。格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，版本号遵循 [语义化版本](https://semver.org/lang/zh-CN/)。

## [Unreleased]

### 新增
- Switch 端支持 https（实验性）：系统模块通过系统自带的 ssl 服务连接，校验证书链、主机名和有效期；插件的服务器地址里端口填 `443` 即使用 https。仍可使用 http。需要在真机上验证。

## [0.2.0] - 2026-12-03

第一个公开版本。

### 新增
- 改名为 **囤囤鼠 SaveSquirrel**（原 SaveSyncNX），加入 NX Zoo 系列，启用新图标；网页后台和 Ultrahand 插件显示中文名。
- 插件在线更新：设置 → 更新与反馈 → 检查更新，同时更新插件和系统模块，下载后校验 SHA-256，重启主机生效。
- 系统模块崩溃报告：插件发现新的 Atmosphère 崩溃报告后可以一键上传（删除内存转储），自动在 GitHub Issues 建档。
- 网页后台新增图标和中文默认站点名。

### 变更
- 系统模块开机时把 `sdmc:/config/SaveSyncNX/` 移到 `sdmc:/config/SaveSquirrel/`（保留配对信息），并删除旧的 `SaveSyncNX.ovl`。
- 系统模块电源与睡眠处理改进。
- 存档文件里的设备标识仍为 `SaveSyncNX`，与已有存档和 NX2Apple 兼容。

## [0.1.0] - 2026-11-28（未公开发布）

### 新增
- 多账号服务器：账号与管理后台（注册方式、配额、设备上限），每个账号独立的主机和存档。
- 存档同步：每个版本都保留、可回滚；互通组让多台主机共享存档；冲突提示。
- JKSV WebDAV 兼容、NX2Apple `save.dmsync` 云存档文件夹。
- 游戏库：titledb 抓取名称 / 图标 / 简介，主机上报名称与图标，自定义名称、收藏夹、隐藏。
- 游玩时长：会话记录（断电不丢、离线排队）、主机系统统计导入，日 / 周 / 月图表、年度热力图、时段与星期分布。
- 系统模块：启动 / 退出游戏提示、配对码配对、设备令牌。
- Ultrahand 插件：同步状态、立即同步、暂停、按游戏策略、历史与恢复、服务器与配对设置（屏幕键盘）。
- 测试：服务器单元测试、端到端 smoke / selftest，以及在 macOS 上按 Switch 栈和堆限制运行真实系统模块与插件的宿主测试。

[0.2.0]: https://github.com/wilsonhuangau/SaveSquirrel/releases/tag/v0.2.0
