# mixAi

macOS 桌面工作台，管理本机 GGUF 模型、局域网节点和云端模型。应用通过 OpenAI 兼容网关提供统一入口，默认监听 `127.0.0.1:18080`。

## 开发

安装 Rust、Node.js、pnpm 和 Xcode Command Line Tools 后，在项目根目录运行：

```sh
pnpm install --frozen-lockfile
pnpm tauri dev
```

运行 `pnpm tauri build` 可生成 `src-tauri/target/release/bundle/` 下的应用和安装镜像（macOS / Windows 共用同一跨平台主干代码）。本机 GGUF 推理依赖 `llama-server`。数据目录默认自动解析：优先读取 `MIXAI_WORKSPACE` 环境变量；macOS 若存在 `~/workspaces/LocalAI` 会自动沿用，否则使用 `~/Library/Application Support/mixAi`；Windows 使用 `%LOCALAPPDATA%\mixAi`。

EVA-02 主题的明日香线稿位于 `src/assets/asuka-portrait-lineart.png`，来自 [DSH EVA 主题](https://github.com/seaison/dsh-plugin-eva-theme)。角色与素材的权利说明见[原项目 NOTICE](https://github.com/seaison/dsh-plugin-eva-theme/blob/main/NOTICE.md)。
