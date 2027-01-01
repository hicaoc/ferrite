# BH4RPN Mod for Radtel RT-950 Pro

> **Unofficial community build based on [Ferrite](https://github.com/FerriteFW/ferrite).**  
> 本项目为基于 [Ferrite](https://github.com/FerriteFW/ferrite) 制作的 **BH4RPN 非官方社区分支**，与 Ferrite 官方项目无关，也不由 Ferrite 官方提供技术支持。使用本版本遇到的问题请在本仓库 [Issues](https://github.com/hicaoc/ferrite/issues) 反馈，请勿提交到官方仓库。

## 本分支新增特性 / What's Added in `bh4rpn`

基于上游 Ferrite `v0.9.21`，额外提供：

- **8 语言电台界面与通用字库（`UPD-35`）**：单一固件包内含英语 + 7 种语言包（简体中文 `zh-CN`、繁體中文 `zh-TW`、日本語 `ja`、Deutsch `de`、Français `fr`、Español `es`、Русский `ru`），支持中文/日文/西里尔/拉丁扩展信道名显示，可在电台 `MENU 0 7 1 3` 实时切换语言。
- **蓝牙（BLE）无线 OTA 刷机**：支持通过 BLE 无线传输压缩固件镜像、断线后按扇区续传、双阶段校验与刷写。
- **配套多语言控制台与在线更新源**：配套 [BH4RPN Console](https://github.com/hicaoc/console)（8 语言界面 + 语言包一键切换），使用 BH4RPN 独立 Ed25519 签名与在线发布源。

## 分支说明 / Branch Structure

| 分支 | 用途 |
| --- | --- |
| **`bh4rpn`**（默认分支） | BH4RPN 社区版开发与发布分支；**向本仓库提交 PR 请以 `bh4rpn` 为目标分支** |
| `main` | 与上游 [`FerriteFW/ferrite`](https://github.com/FerriteFW/ferrite) `main` 保持完全一致的纯净镜像，仅用于同步官方更新 |
| `releases` | 独立签名发布分支，托管已签名的 `.ffw` 与在线更新清单 `latest.json` |

## 如何参与贡献与提交 PR / Contributing & Pull Requests

### 1. 向本仓库（`hicaoc/ferrite`）提交 PR

1. Fork 本仓库并克隆到本地。
2. 基于 **`bh4rpn`** 分支切出你的功能或修复分支：
   ```sh
   git checkout -b feat/your-change origin/bh4rpn
   ```
3. 完成修改并运行本地测试（例如 `cargo test`、`python tools/test_ffw.py`、`python tools/stallcheck.py`、`python tools/regcheck.py`）。
4. 推送分支后，在 GitHub 创建 Pull Request，确认 **base branch 为 `bh4rpn`**（请勿提交到 `main`）。

### 2. 向 Ferrite 官方仓库贡献

Ferrite 官方优先接收 Issue 而非直接 PR（详见 [CONTRIBUTING.md](CONTRIBUTING.md)）。如需向上游反馈通用修复或功能提案，请使用官方的 [Proposed fix 模板](https://github.com/FerriteFW/ferrite/issues/new?template=fix.yml)，**切勿直接把 `bh4rpn` 分支提 PR 给官方**。

---

## 快速开始 / Start Here

1. **获取配套控制台**：使用 [hicaoc/console](https://github.com/hicaoc/console)（`bh4rpn` 分支构建的桌面 `.exe` 或单文件网页版），支持在线拉取本仓库签名的 `.ffw` 固件，也可手动导入本地 `.ffw`。
2. **连接电台**：首次安装请通过写频线连接电台并先完成整机备份；装好本固件后，后续更新支持写频线或蓝牙 BLE OTA。
3. **切换电台语言**：在控制台 Firmware 页面选择目标语言包（无需重刷主固件），刷入后可在电台 `MENU 0 7 1 3` 切换。
4. **恢复原厂**：随时可通过控制台的 Back to stock 页面用你的整机备份恢复原厂固件。

## 固件签名验证 / Release Verification

本分支构建的 `.ffw` 使用 BH4RPN 独立签名密钥（Key ID `724DFD5969BFFC1B`，公钥见 [`minisign.pub`](minisign.pub)），与官方 Ferrite 密钥互相隔离：

```sh
minisign -Vm ferrite-0.9.21-bh4rpn.ffw -P RWQb/L9pWf1NcsqBaF2vbSw04eRIrx73fqhBXwDz3B2FwMgaicwh5KHo
```

## 安全声明 / Safety

- 上电时发射电路默认保持关闭，任何异常均回到安全状态。
- 绝不写入出厂校准区、MCU option bytes 与 bootloader 更新区。
- 发射频段、功率、超时与电量保护均由固件本身检查。

## 开发者文档 / For Developers

编译环境、测试与代码结构说明见 [DEVELOPING.md](DEVELOPING.md)。

## 许可证与商标声明 / Licence & Trademarks

- 本项目遵循 [PolyForm Noncommercial 1.0.0](LICENSE.md) 协议，仅供非商业用途免费使用与修改。
- Required Notice: Copyright 2026 Alex Harvey (https://ferritefw.dev).
- 第三方依赖许可见 [THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md)。
- "Ferrite"、"Ferrite Console"、"Ferrite Pocket" 名称与标识归 FerriteFW 官方发布版本专用（详见 [TRADEMARKS.md](TRADEMARKS.md)）。本仓库为非官方社区修改版，已按商标规则独立命名并移除官方标识。
