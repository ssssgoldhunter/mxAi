# mixAi

macOS 桌面工作台，管理本机 GGUF 模型、局域网节点和云端模型。应用通过 OpenAI 兼容网关提供统一入口，默认监听 `127.0.0.1:18080`。

## 开发

安装 Rust、Node.js、pnpm 和 Xcode Command Line Tools 后，在项目根目录运行：

```sh
pnpm install --frozen-lockfile
pnpm tauri dev
```

运行 `pnpm tauri build` 可生成 `src-tauri/target/release/bundle/` 下的应用和安装镜像。本机 GGUF 推理依赖 `llama-server`。当前默认配置路径为 `/Users/limeng/workspaces/LocalAI/config/settings.yaml`，在其他账户或目录中使用时，请调整 `src-tauri/src/config.rs` 中的工作区路径。

EVA-02 主题的明日香线稿位于 `src/assets/asuka-portrait-lineart.png`，来自 [DSH EVA 主题](https://github.com/seaison/dsh-plugin-eva-theme)。角色与素材的权利说明见[原项目 NOTICE](https://github.com/seaison/dsh-plugin-eva-theme/blob/main/NOTICE.md)。
