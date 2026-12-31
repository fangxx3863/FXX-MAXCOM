# Android USB 串口

需要支持 USB Host 的 Android 手机或平板，以及能传数据的 OTG 转接线。设备由 [usb-serial-for-android 3.12.0](https://github.com/mik3y/usb-serial-for-android/tree/3.12.0) 的内置探测表识别。可尝试标准 CDC ACM、FTDI、CP210x、CH34x 等驱动支持的设备。具体串口参数和控制线取决于所接芯片及驱动能力。

1. 连接 USB 串口，在 MAXCOM 选「串口」，点击刷新。列表中的 `USB:厂商号:产品号:设备号:端口号` 使用十进制，端口号从 0 开始。
2. 选端口并设置波特率、数据位、校验位和停止位。建议先关闭流控。点「连接」，在 Android 系统对话框中允许访问该设备。仅刷新列表不会请求权限。
3. 使用现有收发、终端、绘图及日志功能。若驱动不支持当前参数或流控，改用设备支持的配置后重试。
4. 拔出后，Android 可能收回权限并重新分配设备号。已授权且身份唯一的串口可按序列号跟随。无法确认设备身份时，停止自动重连、刷新列表、重新选择并授权。不要按 VID/PID 猜测多块同型号板卡的身份。

## 构建和检查

在已准备好 Android SDK、NDK、JDK 17 和 Rust Android targets 的环境中，从 `app` 目录运行以下命令。

```sh
npm ci
npx tauri android init --ci
bash scripts/android-native-patch.sh
npx tauri android build --apk
find src-tauri/gen/android/app/build/outputs/apk -name '*.apk' -exec python3 scripts/android/verify-apk.py {} \;
```

原生工程由 Tauri 生成。补丁复制 Activity 和 USB 桥接类，声明可选的 USB Host 能力，并添加固定版本的串口库。每次重新生成原生工程后需再执行补丁。检查脚本依赖 `readelf`，检查发布 APK 的 DEX 类和每个原生库中的 JNI 导出。

## 真机回归

使用已知可用、TX/RX 回环的 USB 转串口适配器，关闭本地回显。

- 刷新端口后只在连接时请求授权。拒绝授权应回到断开状态，重试可再次授权。等待授权时取消连接，迟到的系统回调不应自动打开串口。
- 选择 115200、8N1、无流控，发送 HEX `00 7F 80 FF 0D 0A`，接收的字节应逐一相同。切到 GBK 终端，发送 `D6 D0 CE C4 0D 0A`，应显示“中文”。
- 在另一标签页尝试打开同一端口，应提示占用。断开第一条连接后，可在第二个标签页打开。
- 收发期间拔出设备，检查掉线通知、取消重连及重新授权。用两块同型号设备验证不会切到错误的串口。
- 无 USB Host 功能的设备仍应能安装和使用原有网络传输。
