<h1 align="center">Darmoshark M3 V2 电量监视器</h1>

<p align="center">
  <a href="https://github.com/BearBin1215/darmoshark-monitor/releases/latest"><img src="https://img.shields.io/github/v/release/BearBin1215/darmoshark-monitor?logo=github&label=Release&color=blue&style=flat-square" alt="Release 版本" /></a>
  <img src="https://img.shields.io/badge/Windows-10%20%2F%2011%20x64-0078D4?style=flat-square&logo=windows&logoColor=white" alt="Windows 10 / 11 x64" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-green?style=flat-square" alt="MIT License" /></a>
</p>

适用于 M3 V2 的 Windows 托盘电量监视工具，可显示剩余电量与充电状态。

![浅色与深色主题下，正常电量、正在充电和低电量的托盘图标与悬停提示示意](docs/images/tray-states.png)

*图标取自程序实际渲染结果，并按比例放大；悬停提示为示意内容。*

## 下载与运行

1. 访问 [Releases](https://github.com/BearBin1215/darmoshark-monitor/releases/latest)，下载 `darmoshark-monitor-v<版本号>-windows-x64.zip`。
2. 将压缩包解压至固定目录，双击 `darmoshark-monitor.exe` 运行程序。
3. 程序启动后，鼠标形状的图标显示于任务栏通知区域。若图标位于隐藏图标区域，可将其拖动至任务栏通知区域。

运行环境：**Windows 10 / 11 x64**。

## 查看电量

图标内部的填充高度表示剩余电量。将指针悬停于图标上可查看电量百分比。图标采用单色，并根据系统浅色或深色主题调整显示颜色。

| 状态 | 图标与提示 |
| --- | --- |
| 正常 | 黑色或白色，悬停提示显示 `M3 V2 · 50%` 等电量信息 |
| 正在充电 | 绿色，显示闪电符号；提示中显示“正在充电” |
| 电量低于 10% | 红色；低电量充电时仍为红色，并保留闪电符号 |
| 电量不可用 | 灰色，提示中说明设备状态 |
| 计算机闲置且鼠标未充电 | 暂停主动查询，提示中显示“闲置” |

## 托盘菜单

使用鼠标左键或右键单击托盘图标可打开菜单：

- **立即刷新**：手动获取最新状态。
- **开机自动运行**：默认关闭，启用后随当前用户登录启动。
- **退出**：关闭程序。

自动运行启动项记录当前程序路径。移动程序后，应从新路径启动程序并重新启用自动运行；删除程序前，应关闭自动运行。程序采用单实例运行模式。

## 后台运行

程序通过本地设备接口读取电量，采用低频查询并接收设备主动上报的状态。计算机处于闲置状态且鼠标未充电时，暂停主动查询。

## 兼容性与排查

已验证的设备组合为 **M3 V2 + 8K 接收器**。

电量读取异常时，应检查接收器连接与鼠标唤醒状态，并选择“立即刷新”更新设备状态。鼠标休眠或响应超时时，程序可能显示最近一次获取的电量或相应的设备状态提示。

本项目为非官方开源工具。反馈问题时，应在 [Issues](https://github.com/BearBin1215/darmoshark-monitor/issues) 中提供鼠标型号、接收器及 Windows 版本。

## 许可

本项目采用 [MIT License](LICENSE) 许可发布。第三方许可见 [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt)。
