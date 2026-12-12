# Sekiro DualSense 0.5.6 游玩版

为《只狼：影逝二度》提供 DualSense 触觉反馈、自适应扳机和可选的手柄扬声器音效。需要 64 位 Windows 10 或 11、PC 游戏 1.06 和 USB 有线 DualSense。

## 安装和游玩

1. 把 `game/xinput1_3.dll` 复制到 `sekiro.exe` 所在目录。目录里已有同名 DLL 时，先备份原文件。
2. 插上 DualSense，打开 `Sekiro-Dualsense.exe`。在「游玩」页确认手柄和触觉音频已就绪。
3. 正常从 Steam 启动游戏。伴随程序可以最小化，游玩期间保持运行。

升级时先关闭游戏和旧版程序，再替换 DLL，并把旧版的 `companion.cfg`、`presets` 和自备录音复制到新版对应位置。首次启动会生成缺失的默认设置。通过「游玩」调总强度，在「触感」分组调单项反馈，在「设备」分组调扳机和扬声器。改动自动保存。

## 手柄扬声器

如有自己录制的弹刀音效，可在 `Sekiro-Dualsense.exe` 旁创建 `assets/candidates`，放入 `deflect_1.wav` 至 `deflect_5.wav`。使用 16 位、48 kHz WAV。重新打开程序后在「扬声器」页确认已载入。录音工具和录制说明见项目仓库。

## 排查和卸载

- 手柄未就绪时，检查 USB 线能否传数据，以及其他程序是否正在使用手柄。避免同时运行 DSX 和多个伴随程序。
- 游戏一直显示「等待游戏」时，检查游戏版本和 DLL 的安装位置。
- 卸载时退出游戏，移走本模组的 `xinput1_3.dll`。若安装前备份了其他模组的 DLL，可恢复该文件。

本项目是非官方模组，采用 GPL-3.0-or-later。[项目源码与完整说明](https://github.com/Jinbright/Sekiro-Dualsense)。
