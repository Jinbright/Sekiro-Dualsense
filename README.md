# sekiro-dualsense

给《只狼：影逝二度》（PC）加上 PS5 DualSense 的**触觉反馈、自适应扳机和手柄扬声器音效**。
*English summary below.*

> 非官方、粉丝制作的 mod，与 FromSoftware、Activision、Sony 没有任何关系，相关商标归各自所有者。
> 本仓库**不包含任何游戏文件或游戏音频**。

**当前版本为 0.5.0。** 实机测试覆盖 Windows、游戏 1.06 和 USB 有线 DualSense。

## 功能

各项触感的强度、开关和波形都可以独立调整。

| 类别 | 触感 |
|---|---|
| 战斗 | 弹刀、格挡、砍中、被防住、被敌人弹开、看破、忍杀（刺入 / 落下刺入 / 拔刀 / 终结）、血烟术、傀儡术、血刀术、闪避 |
| 工具 | 钩绳（发射 / 到位）与十种忍义手家族，包括蓄力、旋砍、位移、横扫、追击和回声等变体动作 |
| 道具 | 伤药葫芦和三种抗性葫芦、解毒粉、灭火粉、驱怖粉、药丸、五种糖、陶片、油和灰烬团，以及通用道具轻震 |
| 移动 | 跳跃、落地、脚步（左右交替，不区分真实左右脚） |

道具页按饮用、药粉与药丸、糖、投掷和通用分组。四种葫芦、三种药粉和五种糖各共用一项设置，油与灰烬团共用投掷设置。

另外还有：L2 / R2 自适应扳机（**能用时才有阻力**：L2 看能不能钩绳，R2 看有没有装忍义手、纸人够不够；钩绳发射、手里剑射出时短促反馈）；弹刀时手柄扬声器播放音效（可自己录一段原声替换，见下文）。

## 需要

- Windows 10 / 11，64 位
- 只狼 PC 版 **1.06**（`sekiro.exe` 文件版本 1.6.0.0）
- DualSense，**USB 有线连接**（蓝牙未支持）
- Steam Input 保持默认即可；**不要同时开 DSX**

## 安装

1. 从 [Releases](https://github.com/Jinbright/Sekiro-Dualsense/releases) 下载并解压，或自己编译（见[开发](docs/DEVELOPMENT.md)）得到 `dist` 文件夹。下面的 `dist` 就是解压出来的文件夹。
2. 把 `dist\game\xinput1_3.dll` 复制到 `sekiro.exe` 所在的文件夹。
3. 每次玩之前先打开 `dist\Sekiro-Dualsense.exe`，再启动游戏。窗口可以最小化，关掉它触感就停了。（不想要界面就用 `dist\start.cmd`，功能相同。两个不要同时开。）

**升级旧版**时关闭游戏和伴随程序，替换游戏目录里的 DLL，把旧版程序旁的 `companion.cfg`、`presets` 和自备录音复制到新版对应位置。

**卸载**时删除游戏目录中由本模组安装的 `xinput1_3.dll`。如果安装前备份了其他模组的同名 DLL，可以恢复那份备份。`sekiro_probe.tsv` 是可选的本地日志。

如果退出游戏后扳机还有阻力，运行 `probe.exe triggers off`。

## 调节

在 `Sekiro-Dualsense.exe` 的窗口里调：每种触感的开关、强度、波形，扳机的手感，扬声器，还能试震、撤销和存预设。

「工具」页顶部可以按忍义手家族筛选。共用反馈的型号使用同一个滑块，独立的蓄力、追击或爆炸效果有自己的滑块。「扳机」页可以调节 R2 的家族阻力。

设置都存在同一个文件 `companion.cfg` 里，也可以直接手改，窗口只会动你改过的那几行。第一次运行会在程序旁生成它，保存后约 1 秒生效，不用重启。软件更新时只会补上新触感，不会改动你调过的数值。

```ini
[effect:弹刀]
event = s000030202     # 游戏里代表这个动作的音效编号
pattern = deflect      # 波形
strength = 1.0         # 强度倍率，0 = 关，最多 3.0
enabled = yes
```

## 手柄扬声器的弹刀声

出于版权原因，仓库里没有游戏原声，没有录音时手柄扬声器不发声。想要原声，可以自己录：

运行 `dist\record-sound.cmd`，按提示操作即可。或者手动：

1. 游戏里把音乐和语音调到 0，音效最大。
2. 运行 `probe.exe record 600 cap.wav`，再去弹刀十次以上（只录游戏自己的声音，不录麦克风）。
   `Sekiro-Dualsense.exe`（或 `start.cmd`）要一直开着，第 3 步需要它写的 `session.tsv`。
3. `probe.exe rank cap.wav session.tsv assets\candidates` 自动挑出几段，放进 `assets\candidates` 即可。

录下的声音只供你自己使用，请不要分享或提交到仓库。

## 工作原理

```
sekiro.exe ── FMOD 音效事件 ──> xinput1_3.dll（只挂 FMOD、只读几个内存值，不改游戏代码）
                                      │ 本机 UDP
                                      ▼
        Sekiro-Dualsense.exe / companion.exe ──> 手柄触觉（USB 音频 3/4 声道）
                                              ──> 自适应扳机（HID）
                                              ──> 手柄扬声器（USB 音频 1/2 声道）
```

伴随程序使用音效事件、装备及道具编号、动画和纸人变化识别动作。已验证的音效见 [docs/EVENTS.md](docs/EVENTS.md)，忍义手覆盖范围见 [docs/PROSTHETICS.md](docs/PROSTHETICS.md)。

## 已知限制

- 只支持 USB、只测过游戏 1.06。
- 受击沿用游戏原版震动。
- 脚步的左右是交替模拟的。
- 部分动作靠纸人消耗确认发动。锁定纸人数量可能影响这些动作的识别。各家族与变体的反馈见 [忍义手对照](docs/PROSTHETICS.md)。
- "能用时才有阻力"要只读地读取游戏内存，只认 1.06 这一个 `sekiro.exe`，其他版本自动退回常驻阻力。开局纸人就是 0 时会保留阻力。
- 偶尔可能与其他改写手柄震动的程序冲突：**Steam 的震动模式会让触觉消失**，伴随程序会自动抢回来。

## 许可

[GPL-3.0-or-later](LICENSE)。你可以自由使用、修改和再分发，但衍生作品也必须以 GPL 开源。第三方说明见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。

---

## English

An unofficial, fan-made mod that gives *Sekiro: Shadows Die Twice* (PC) real DualSense **haptics**, **adaptive triggers** and a **controller-speaker** deflect sound. Wired USB only, tested on game version 1.06 with one PC and one controller. Contains no game files or game audio.

The `xinput1_3.dll` proxy reports FMOD sound events. On the supported game build it also reads grapple and prosthetic availability, player action state, and attack contacts. `Sekiro-Dualsense.exe` provides the settings window and plays the effects. `companion.exe` is the command-line alternative. Version 0.5.0 adds feedback for Bloodsmoke, Puppeteer, Bestowal, and plunging deathblows, with player contact checks to reduce feedback from nearby fights after Puppeteer. See [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) for build instructions and [docs/EVENTS.md](docs/EVENTS.md) for trigger details.

Contributions are welcome: see [CONTRIBUTING.md](CONTRIBUTING.md).
