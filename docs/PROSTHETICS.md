# 忍义手对照 / Prosthetic tools

编号就是 `EquipParamWeapon` 的行号，程序从内存读到的"当前忍义手"就是它（见 [MEMORY.md](MEMORY.md)）。
十位以上是类别（70–79），百位是强化等级。**逐个适配触感还没做**，这里先记下已经查到的。

## 编号与名字

| 编号 | 中文 | 日文 | 英文 |
|---|---|---|---|
| 70000 | 手里剑 | 手裏剣 | Loaded Shuriken |
| 70100 | 陀螺手里剑 | 独楽手裏剣 | Spinning Shuriken |
| 70200 | 刺穿陀螺 | 貫き独楽 | Gouging Top |
| 70300 | 幻影苦无 | まぼろしクナイ | Phantom Kunai |
| 70400 | 金钱镖 | 銭つぶて | Sen Throw |
| 70500 | 琉璃手里剑 | 瑠璃の手裏剣 | Lazulite Shuriken |
| 71000 | 爆竹 | 爆竹 | Shinobi Firecracker |
| 71100 | 弹簧式爆竹 | 爆竹・バネ式 | Spring-load Firecracker |
| 71200 | 长效火花 | 長火花 | Long Spark |
| 71300 | 紫烟火花 | 紫煙火花 | Purple Fume Spark |
| 72000 | 吹火筒 | 火吹き筒 | Flame Vent |
| 72100 | 弹簧式吹火筒 | 火吹き筒・バネ式 | Spring-load Flame Vent |
| 72200 | 气长吹火筒 | 息長の火吹き筒 | Okinaga's Flame Vent |
| 72300 | 琉璃之净火 | 瑠璃の浄火 | Lazulite Sacred Flame |
| 73000 | 机关斧 | 仕込み斧 | Loaded Axe |
| 73100 | 弹簧式机关斧 | 仕込み斧・バネ式 | Spring-load Axe |
| 73200 | 火镰式机关斧 | 仕込み斧・火打ち式 | Sparking Axe |
| 73300 | 琉璃斧 | 瑠璃の斧 | Lazulite Axe |
| 74000 | 雾鸦 | 霧がらす | Mist Raven |
| 74100 | 老羽雾鸦 | 老い羽の霧がらす | Aged Feather Mist Raven |
| 74200 | 神羽雾鸦 | ぬし羽の霧がらす | Great Feather Mist Raven |
| 75000 | 锈丸 | 錆び丸 | Sabimaru |
| 75100 | 表里锈丸 | 錆び丸・表裏 | Improved Sabimaru |
| 75200 | 穿刺锈丸 | 貫きの錆び丸 | Piercing Sabimaru |
| 75300 | 琉璃锈丸 | 瑠璃の錆び丸 | Lazulite Sabimaru |
| 76000 | 机关伞 | 仕込み傘 | Loaded Umbrella |
| 76100 | 磁铁轴机关伞 | 仕込み傘・磁鉄軸 | Loaded Umbrella - Magnet |
| 76200 | 朱雀红莲伞 | 朱雀の紅蓮傘 | Suzaku's Lotus Umbrella |
| 76300 | 凤凰紫青伞 | 鳳凰の紫紺傘 | Phoenix's Lilac Umbrella |
| 77000 | 神隐 | 神隠し | Divine Abduction |
| 77100 | 二度神隐 | 二神隠し | Double Divine Abduction |
| 77200 | 捐赠簿 | 御寄進回し | Golden Vortex |
| 78000 | 机关长枪 | 仕込み槍 | Loaded Spear |
| 78100 | 突刺式机关长枪 | 仕込み槍・突式 | Loaded Spear Thrust Type |
| 78200 | 回旋式机关长枪 | 仕込み槍・回転式 | Loaded Spear Cleave Type |
| 78300 | 螺旋号 | 螺旋号 | Spiral Spear |
| 78400 | 火舌 | 火走り | Leaping Flame |
| 79000 | 口哨 | 指笛 | Finger Whistle |
| 79100 | 回声口哨 | 山びこ | Mountain Echo |
| 79200 | 爱哭鬼 | 泣き虫 | Malcontent |

编号与英文名来自 [SekiroTool](https://github.com/borgCode/SekiroTool)（1896497），与
[Paramdex](https://github.com/soulsmods/Paramdex) 的开发用名（如 71200 = 爆竹LV3-A 炸裂時間延長）逐个对得上。
中日文名来自 [GameGene 图鉴](https://gamegene.cn/wiki/248)，按日文名和功能对应到编号；
不同攻略的中文译名略有出入（如"穿刺陀螺 / 刺穿陀螺"），**还没和游戏里的文字逐个核对**。

## 什么时候触发

**通用判据：** 当前忍义手已知，且纸人减少了它的消耗量。不用知道音效编号，任何忍义手都适用。
要排除同样消耗纸人的流派招式，并考虑读内存有几毫秒到一帧的延迟。

从按下到扣纸人的帧数（60 帧/秒），来自 RustSekiro 在模拟器里跑原版代码的记录，**没有在真机上测过**：

| 忍义手 | 扣纸人 | 数量 | | 忍义手 | 扣纸人 | 数量 |
|---|---|---|---|---|---|---|
| 手里剑 | 24 | 1 | | 机关伞 | 1 | 1 |
| 爆竹 | 24 | 2 | | 神隐 | 30 | 3 |
| 吹火筒 | 48 | 3 | | 机关长枪 | 48 | 1 |
| 机关斧 | 74 | 2 | | 口哨 | 72 | 3 |
| 锈丸 | 32 | 1 | | | | |

## 已有日志里的音效

从以前几局的日志里按"按下 R2 且扣了纸人"提取，时间从按下算起（毫秒，中位数）。

| 忍义手 | 次数 | 先出现 | 主要时刻 | 把握 |
|---|---|---|---|---|
| 手里剑 70000 | 26 | `c000004042` 49 | `c228004001` 364 | 高，已在用 |
| 长效火花 71200 | 7 | `c000006500` 88（不专属） | `s000300001` 591，7/7；`c800000000` 1075，7/7 | 中，所有日志里两者都只有 11 次 |
| 捐赠簿 77200 | 10 | `s000300196` 165、`c000004046` 178，各 10/10 | `s000300190` 549、`s000304192` 583，各 10/10 | 中，后两个在别处也出现过 |

其余 37 种没有日志。
