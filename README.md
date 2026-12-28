# 应用一键开关（OneClick App Switch）

一款 Windows 桌面工具：把常用软件、游戏和工作集集中在一个窗口里，一键全部打开或关闭，省去逐个点击的麻烦。

- 中文界面显示：**应用一键开关**
- 英文界面显示：**OneClick App Switch**
- 当前版本：**v1.0.1**
- 运行平台：Windows 10 / 11（64 位）

## 界面预览

![主窗口](预览/主窗口.png)

![设置窗口](预览/设置窗口.png)

![游戏管理窗口](预览/游戏窗口.png)

## 功能特性

- **一键开关**：批量启动列表里的全部应用，或一键关闭正在运行的应用；关闭时会递归结束进程树，减少残留。
- **应用管理**：支持 `.exe` 程序和快捷方式，可直接拖入窗口添加；支持拖拽排序、分组、隐藏启动、启动到托盘、开机自启，以及进程掉线后自动拉起。
- **游戏模式**：游戏启动时自动关闭其他已添加应用，全部游戏退出后只恢复刚才被关闭的那批，不影响原本未运行的应用。
- **工作集**：为不同场景准备不同的软件组合，切换工作集即可切换当前管理的应用范围。
- **定时与触发任务**：支持按指定时间、间隔、进程出现或消失自动执行启动 / 关闭，也支持通过命令行控制。
- **调试与诊断**：内置调试模式、功能自检、运行日志和诊断报告，方便排查功能联动或启动异常。
- **界面与外观**：支持圆角、真亚克力（毛玻璃）皮肤、主题色自定义、中英文界面、Resource Han Rounded CN 圆体字体、减少动效、高对比度、多显示器与高 DPI 适配。
- **启动与关闭**：以普通权限运行时，需要管理员权限的应用会正常弹出 UAC，不需要的应用直接启动；关闭应用时优先正常关闭，超时后再强制清理，并可选关闭前确认。
- **托盘与通知**：支持关闭到托盘、托盘气泡通知、全局快捷键等。

## 快速上手

1. 把程序或快捷方式直接拖进窗口，或点击主界面右上角的“＋ 添加应用”来添加。
2. 在主界面点击“一键打开全部 / 一键关闭全部”，也可以使用每行右侧的按钮单独操作或置前。
3. 点击右上角齿轮进入设置，可调整语言、主题、开机自启、后台内存回收和确认强制关闭等。
4. 游戏模式、定时 / 触发任务、工作集等入口都在主界面，鼠标悬停即可查看说明。
5. 点击主界面右上角的“软件介绍”可查看软件简介与当前版本号。

## 命令行参数

程序支持在命令行或快捷方式中携带以下参数：

| 参数 | 说明 |
| --- | --- |
| 无参数 | 启动主界面 |
| `--show` | 显示主界面 |
| `--open-all` | 一键打开全部应用 |
| `--close-all` | 一键关闭全部应用 |
| `--group <分组名>` / `--group=<分组名>` | 操作指定分组 |
| `--autostart` | 开机自启动时使用，启动后隐藏到托盘 |

示例：

```powershell
& ".\OneClick App Switch.exe" --open-all
& ".\OneClick App Switch.exe" --group "游戏"
```

## 配置文件与数据

配置与运行数据保存在：

```text
%APPDATA%\OneClickApps\
```

常见文件包括：

- `apps.xml`：应用列表、分组、工作集、设置等主配置
- `tasks.txt`：定时 / 触发任务
- `run.log`：运行日志
- `diagnostics.txt`：诊断报告
- `error.log`：错误日志
- `tracked_processes.txt`：进程追踪记录
- `backups\`：配置自动备份

## 运行环境

- Windows 10 / 11 64 位
- 无需安装 .NET 运行时或 Visual C++ 运行库（已静态链接 CRT）
- 界面使用 Windows 自带的 Direct2D / DirectWrite / DirectComposition

## 从源码构建

环境要求：

- Rust 工具链（MSVC 目标）
- Visual Studio 2022 或 Visual Studio Build Tools（含“使用 C++ 的桌面开发”）
- Windows 10 / 11 SDK

在项目根目录执行：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File build.ps1
```

构建完成后会在项目根目录生成：

```text
OneClick App Switch.exe
```

仅做语法检查可执行：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File build.ps1 -Check
```

## 项目结构

```text
OneClick App Switch/
├─ src/                    # Rust 源码
├─ assets/
│  ├─ app.ico              # 应用图标（天蓝色多尺寸图标）
│  ├─ chars.txt            # 内嵌字体字符集
│  └─ fonts/               # 内嵌 Resource Han Rounded CN 字体
├─ 预览/                   # 界面预览截图
├─ Cargo.toml              # 包信息与依赖（版本号来源）
├─ Cargo.lock
├─ build.rs                # 嵌入图标、清单与版本信息
├─ build.ps1               # 一键构建脚本
├─ app.manifest            # 应用清单（DPI 等）
├─ 更新日志.txt            # 版本修改记录
├─ LICENSE                 # GPL-3.0 开源许可证
├─ README.md
└─ OneClick App Switch.exe # 构建产物
```

## 版本记录

每个版本的修改内容见 [更新日志.txt](更新日志.txt)。

## 许可证（LICENSE）

本项目采用 **GNU General Public License v3.0（GPL-3.0）** 开源许可证。

你可以自由使用、修改和分发本软件；如果分发修改后的版本，衍生作品也必须以 GPL-3.0 开源，并附带许可证文本。完整条款见项目根目录下的 [LICENSE](LICENSE) 文件，或访问 <https://www.gnu.org/licenses/gpl-3.0.html>。