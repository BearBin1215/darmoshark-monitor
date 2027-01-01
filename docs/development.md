# 开发与发布

开发环境为 Windows x64、Rust stable MSVC 工具链及 Visual Studio C++ 构建工具。设备标识、报文格式与解析规则见 [协议说明](protocol.md)。

各状态与尺寸的图标对照见 [图标渲染预览](tray-preview.png)。

## 构建与检查

在仓库根目录运行以下命令：

```powershell
.\build.ps1
cargo +stable fmt --all -- --check
cargo +stable clippy --locked --all-targets -- -D warnings
```

`build.ps1` 执行单元测试和 release 构建，并将程序、README、许可和 `docs` 复制到 `dist`。可通过 `-OutputDirectory <目录>` 指定输出目录；测试已单独通过时，可使用 `-SkipTests` 跳过测试步骤。分发时应保留许可文件，依赖许可见根目录的 `THIRD-PARTY-NOTICES.txt`。

单独执行测试：

```powershell
cargo +stable test --locked
```

仓库使用 `Cargo.lock` 固定依赖版本。

## 构建目录占用

开发和测试配置关闭增量编译，并保留文件和行号调试信息，以减少构建缓存占用。这些设置可能增加重复构建耗时，并限制变量和类型信息的调试能力。发布配置使用体积优化、LTO 和符号剥离。

可通过 `cargo clean` 清理 Cargo 构建目录。

## 设备诊断

执行一次性诊断前，应通过托盘菜单退出程序：

```powershell
Start-Process .\dist\darmoshark-monitor.exe -ArgumentList '--diagnose diagnostic.txt' -Wait
Get-Content .\diagnostic.txt
```

诊断结果写入本地文本文件，包含设备标识、原始状态报告和解析结果。

## CI 门禁

分支推送和拉取请求（PR）触发 [CI 工作流](https://github.com/BearBin1215/darmoshark-monitor/blob/main/.github/workflows/ci.yml)，在 Windows 上运行格式检查、Clippy 和单元测试。可在 GitHub 分支保护或 ruleset 中将 `CI / Rust checks` 设为合并必需检查。

## 发布版本

[Release 工作流](https://github.com/BearBin1215/darmoshark-monitor/blob/main/.github/workflows/release.yml) 由推送 `v*` 标签触发。发布前应完成以下操作：

1. 更新 `Cargo.toml` 的版本，运行 `cargo check` 同步 `Cargo.lock`。
2. 提交版本变更，并确保待发布提交已推送至远程仓库。
3. 创建并推送与 Cargo 版本一致的标签，例如：

```powershell
git tag -a v0.1.0 -m 'Release v0.1.0'
git push origin v0.1.0
```

每个版本应使用独立标签。`v0.2.0-rc.1` 必须对应 Cargo 版本 `0.2.0-rc.1`，工作流将其标记为预发布版本。

发布工作流复用 CI 检查，并验证标签和 Cargo 版本完全一致。检查通过后，构建 Windows x64 便携包、生成 `SHA256SUMS.txt`，完成文件校验后创建 GitHub Release。例如，`v0.1.0` 的文件名为 `darmoshark-monitor-v0.1.0-windows-x64.zip`。

Release 正文由 git-cliff 根据当前版本与前一版本之间的提交自动生成，首次发布包含此前全部提交。`feat:`、`fix:`、`perf:` 等 Conventional Commits 按类型自动分类；普通提交保留，合并提交跳过。正文附有提交链接和版本对比链接，可通过根目录的 `cliff.toml` 调整分组和模板。
