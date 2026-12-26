//! 真实设备会打印的各种行：每条连续发 12 遍（`{i}` 为递增序号，`{n}` 为 0~6 循环），
//! 检查稳定后的通道与最后一帧，并确认切块方式不影响结果。
mod plot_util;

use maxcom_core::plot::format::AsciiSplit;
use maxcom_core::plot::PlotEvent;
use plot_util::*;

/// (一轮的内容, 通道 `名<单位>|…`, 最后一帧；分包模式各通道用 ` / ` 隔开)
type Case = (&'static str, &'static str, &'static str);

/// 评审中复现过问题的写法
#[rustfmt::skip]
const STREAM_REVIEWED: &[Case] = &[
    (">pitch:13.5,roll:-3.2,yaw:93.{n}", "pitch|roll|yaw", "13.5 -3.2 93.4"),
    (">temp:25.{n},hum:48", "temp|hum", "25.4 48"),
    (">temp:123456:25.{n}|g", "temp", "25.4"),
    ("[12{n}] [M1] rpm=11 cur=2.1\n[12{n}] [M2] rpm=-11 cur=-2.1", "M1.rpm|M1.cur|M2.rpm|M2.cur", "11 2.1 -11 -2.1"),
    ("[1234{n}] [INFO] temp=25.3", "temp", "25.3"),
    ("【电机1】转速=1501 电流=2.1\n【电机2】转速=-1501 电流=-2.1", "电机1.转速|电机1.电流|电机2.转速|电机2.电流", "1501 2.1 -1501 -2.1"),
    ("[T1] temp=25 hum=41\n[T2] temp=26 hum=42", "T1.temp|T1.hum|T2.temp|T2.hum", "25 41 26 42"),
    ("Quaternion(w=0.99, x=0.1, y=0.2, z=0.{n})", "Quaternion.w|Quaternion.x|Quaternion.y|Quaternion.z", "0.99 0.1 0.2 0.4"),
    ("RX {\"a\":1,\"b\":{n}}", "a|b", "1 4"),
    ("[0001234{n}] [sensor] 25.3,48.2", "|", "25.3 48.2"),
    ("[1234{n}][INFO] speed 100 cur 2.5", "speed|cur", "100 2.5"),
    ("Loop #{i} temp=20 hum=40", "temp|hum", "20 40"),
    ("第{i}次 温度=26 湿度=40", "温度|湿度", "26 40"),
    ("No.{i} temp=20", "temp", "20"),
    ("seq{i}: temp=20", "temp", "20"),
    ("Sample {i}: 2.5", "Sample", "2.5"),
    ("T+{i} temp=20", "temp", "20"),
    ("{i}ms: temp=20", "temp", "20"),
    ("Sample #{i} temp=20", "temp", "20"),
    ("Sample #{i}: 2.5", "Sample", "2.5"),
    ("第{i}次采样: 2.5", "采样", "2.5"),
    ("adc 204{n} -> 1.65{n} V", "adc[0]|adc[1]<V>", "2044 1.654"),
    ("No.{i} temp=20 hum=40", "temp|hum", "20 40"),
    ("12.01V,123mA,1.476W", "<V>|<mA>|<W>", "12.01 123 1.476"),
    ("25.3℃,48.2%,3920mV", "<℃>|<%>|<mV>", "25.3 48.2 3920"),
    ("ACC,11,2,3\nGYR,41,5,6", "ACC[0]|ACC[1]|ACC[2]|GYR[0]|GYR[1]|GYR[2]", "11 2 3 41 5 6"),
    ("$ACC,11,2,3\n$GYR,41,5,6", "ACC[0]|ACC[1]|ACC[2]|GYR[0]|GYR[1]|GYR[2]", "11 2 3 41 5 6"),
    ("M1,1501,2.1\nM2,-1501,-2.1", "M1[0]|M1[1]|M2[0]|M2[1]", "1501 2.1 -1501 -2.1"),
    ("[M1] 1501,2.1\n[M2] -1501,-2.1", "M1[0]|M1[1]|M2[0]|M2[1]", "1501 2.1 -1501 -2.1"),
    ("电机1，转速=1501，电流=2.1\n电机2，转速=-1501，电流=-2.1", "电机1.转速|电机1.电流|电机2.转速|电机2.电流", "1501 2.1 -1501 -2.1"),
    ("RUN,1,2\nRUN,1,3\nSTOP,0,0", "|", "0 0"),
    ("计数=12个", "计数<个>", "12"),
    ("步数：12345步", "步数<步>", "12345"),
    ("流量：1.23升/分", "流量<升/分>", "1.23"),
    ("次数=13次", "次数<次>", "13"),
    ("心率:72次/分 血氧:98%", "心率<次/分>|血氧<%>", "72 98"),
    ("+5V=5.02 +12V=11.98 -12V=-12.03", "+5V|+12V|-12V", "5.02 11.98 -12.03"),
    ("+5V: 5.02V, +3.3V: 3.31V", "+5V<V>|+3.3V<V>", "5.02 3.31"),
    ("V+=12.0 V-=-12.0", "V+|V-", "12 -12"),
    ("I+=1.2 I-=0.3", "I+|I-", "1.2 0.3"),
    ("#1 rpm=1501 cur=2.1\n#2 rpm=-1501 cur=-2.1", "#1.rpm|#1.cur|#2.rpm|#2.cur", "1501 2.1 -1501 -2.1"),
    ("#{i} rpm=1501 cur=2.1", "rpm|cur", "1501 2.1"),
    ("1000 iq 0.5 id 0.1", "iq|id", "0.5 0.1"),
    ("1000, iq 0.5, id 0.1", "iq|id", "0.5 0.1"),
    ("in 3.3 out 5.0", "in|out", "3.3 5"),
];

/// 其余写法
#[rustfmt::skip]
const STREAM: &[Case] = &[
    ("bus: 24.1V 3.2A 77.1W", "bus[0]<V>|bus[1]<A>|bus[2]<W>", "24.1 3.2 77.1"),
    ("VBAT: 3.7V, IBAT: -120mA, SOC: 87%", "VBAT<V>|IBAT<mA>|SOC<%>", "3.7 -120 87"),
    ("[PID] sp=100.0 pv=98.{n} out=45.2", "sp|pv|out", "100 98.4 45.2"),
    ("[CAN] id=0x123 temp=25", "id|temp", "291 25"),
    ("Pitch=1.2 Roll=-0.5 Yaw=180.0 deg", "Pitch|Roll|Yaw<deg>", "1.2 -0.5 180"),
    ("Accel X: 0.01, Y: -0.02, Z: 9.81\nGyro X: 1.0, Y: 2.0, Z: 3.0", "Accel.X|Accel.Y|Accel.Z|Gyro.X|Gyro.Y|Gyro.Z", "0.01 -0.02 9.81 1 2 3"),
    ("Accel X: 0.01, Y: -0.02, Z: 9.81", "Accel X|Y|Z", "0.01 -0.02 9.81"),
    ("Mag[0]=12 Mag[1]=13 Mag[2]=14", "Mag[0]|Mag[1]|Mag[2]", "12 13 14"),
    ("q0:0.99 q1:0.01 q2:0.02 q3:0.03", "q0|q1|q2|q3", "0.99 0.01 0.02 0.03"),
    ("dist = 123.4 cm", "dist<cm>", "123.4"),
    ("Distance: 0.52 m, Strength: 1200", "Distance<m>|Strength", "0.52 1200"),
    ("Lux = 345.6 lx", "Lux<lx>", "345.6"),
    ("T=25.3*C H=40%RH", "T<C>|H<%RH>", "25.3 40"),
    ("T: 25.3 ℃  H: 40.1 %RH  P: 1013.2 hPa", "T<℃>|H<%RH>|P<hPa>", "25.3 40.1 1013.2"),
    ("co2 412 ppm tvoc 3 ppb", "co2<ppm>|tvoc<ppb>", "412 3"),
    ("PM1.0: 5 ug/m3, PM2.5: 12 ug/m3, PM10: 15 ug/m3", "PM1.0<ug/m3>|PM2.5<ug/m3>|PM10<ug/m3>", "5 12 15"),
    ("PM2.5=12 PM10=15", "PM2.5|PM10", "12 15"),
    ("lat=31.23{n} lon=121.47{n} sats=9", "lat|lon|sats", "31.234 121.474 9"),
    ("heading=182.3° speed=1.2m/s", "heading<°>|speed<m/s>", "182.3 1.2"),
    ("rpm: 1500 / 3000", "rpm[0]|rpm[1]", "1500 3000"),
    ("encoder left=1023 right=-1022", "encoder.left|encoder.right", "1023 -1022"),
    ("left_enc 1023 right_enc -1022", "left_enc|right_enc", "1023 -1022"),
    ("Vout 3.301V Iout 0.52A", "Vout<V>|Iout<A>", "3.301 0.52"),
    ("[00:00:12.345] temp: 25.{n}", "temp", "25.4"),
    ("2024-05-12T12:34:5{n}Z temp=25.3 hum=40", "temp|hum", "25.3 40"),
    ("12:34:5{n}.123 -> 25.3,40.1", "|", "25.3 40.1"),
    ("1{n}000,25.3,40.1", "||", "14000 25.3 40.1"),
    ("{n};1.5;2.5", "||", "4 1.5 2.5"),
    ("1.0\t2.0\t3.{n}", "||", "1 2 3.4"),
    ("1.0 | 2.0 | 3.{n}", "||", "1 2 3.4"),
    ("| 1.0 | 2.0 | 3.{n} |", "||", "1 2 3.4"),
    ("{1.0, 2.0, 3.{n}}", "||", "1 2 3.4"),
    ("(1.0, 2.0, 3.{n})", "||", "1 2 3.4"),
    ("<1.0,2.0,3.{n}>", "||", "1 2 3.4"),
    ("[1.0, 2.0, 3.{n}]", "||", "1 2 3.4"),
    ("imu {\"ax\":0.1,\"ay\":0.2,\"az\":9.{n}}", "ax|ay|az", "0.1 0.2 9.4"),
    ("{\"imu\":{\"ax\":0.1,\"ay\":0.{n}},\"t\":25.1}", "imu.ax|imu.ay|t", "0.1 0.4 25.1"),
    ("{\"adc\":[1,2,{n}]}", "adc[0]|adc[1]|adc[2]", "1 2 4"),
    ("{\"sensor\":\"DHT22\",\"temp\":25.{n},\"ok\":true}", "temp", "25.4"),
    ("{\"temp\":\"25.{n}\",\"hum\":\"40\"}", "temp|hum", "25.4 40"),
    ("[{\"n\":\"a\",\"v\":1},{\"n\":\"b\",\"v\":{n}}]", "v[0]|v[1]", "1 4"),
    ("temp=25.3;hum=40;press=1013", "temp|hum|press", "25.3 40 1013"),
    ("temp:25.3|hum:40|press:1013", "temp|hum|press", "25.3 40 1013"),
    ("temp=25.3 , hum=40 , press=1013", "temp|hum|press", "25.3 40 1013"),
    ("TEMP(C)=25.3 HUM(%)=40", "TEMP<C>|HUM<%>", "25.3 40"),
    ("temp (°C): 25.3, hum (%): 40", "temp<°C>|hum<%>", "25.3 40"),
    ("Temperature = 25.3 degC, Humidity = 40 pct", "Temperature<degC>|Humidity<pct>", "25.3 40"),
    ("温度25.3℃ 湿度40.1%", "温度<℃>|湿度<%>", "25.3 40.1"),
    ("温度 25.3 湿度 40.1", "温度|湿度", "25.3 40.1"),
    ("温度：25.3℃，湿度：40.1%，气压：1013.2百帕", "温度<℃>|湿度<%>|气压<百帕>", "25.3 40.1 1013.2"),
    ("当前电压为 3.30V", "当前电压为<V>", "3.3"),
    ("电机转速 1500 转/分", "电机转速<转/分>", "1500"),
    ("左轮: 120 右轮: 118", "左轮|右轮", "120 118"),
    ("I/sensor: temp=25.3", "temp", "25.3"),
    ("[I/main] speed=100 (func:12)", "speed|func", "100 12"),
    ("<info> app: temp 25.3 C", "temp<C>", "25.3"),
    ("[00:00:01.234,567] <inf> main: ax=0.1 ay=0.2", "ax|ay", "0.1 0.2"),
    ("main.c:123: temp=25.3", "temp", "25.3"),
    ("[main.c:123] temp=25.3", "temp", "25.3"),
    ("(main.c:45) val: 12", "val", "12"),
    ("INFO:root:temp=25.3", "root.temp", "25.3"),
    ("INFO - temp=25.3 hum=40", "temp|hum", "25.3 40"),
    ("WARN temp=85.3 over limit", "temp", "85.3"),
    ("ERROR code=5", "code", "5"),
    ("ERR,25,48", "|", "25 48"),
    ("temp,25.3,hum,40.1", "temp|hum", "25.3 40.1"),
    ("A0=512 A1=513 A2=514", "A0|A1|A2", "512 513 514"),
    ("A0:512,A1:513,A2:514", "A0|A1|A2", "512 513 514"),
    ("ch0,512\nch1,513", "ch0|ch1", "512 513"),
    ("CH1: 1.23 CH2: 2.34 CH3: 3.45 CH4: 4.56", "CH1|CH2|CH3|CH4", "1.23 2.34 3.45 4.56"),
    ("CH1 1.23 CH2 2.34 CH3 3.45", "CH1|CH2|CH3", "1.23 2.34 3.45"),
    ("raw 2047 filt 2040.5", "raw|filt", "2047 2040.5"),
    ("raw:2047 filt:2040.5 err:-6.5", "raw|filt|err", "2047 2040.5 -6.5"),
    ("err=0.5 int=1.2 der=-0.1 out=5.5", "err|int|der|out", "0.5 1.2 -0.1 5.5"),
    ("Kp=1.2, Ki=0.5, Kd=0.01", "Kp|Ki|Kd", "1.2 0.5 0.01"),
    ("P:1.2 I:0.5 D:0.01", "P|I|D", "1.2 0.5 0.01"),
    ("set 100 act 98.5 out 45", "set|act|out", "100 98.5 45"),
    ("target:100,actual:98.5", "target|actual", "100 98.5"),
    ("duty=45.2% freq=20kHz", "duty<%>|freq<kHz>", "45.2 20"),
    ("duty: 45.2 %, freq: 20 kHz", "duty<%>|freq<kHz>", "45.2 20"),
    ("cpu 12.5% mem 45.6%", "cpu<%>|mem<%>", "12.5 45.6"),
    ("free heap: 123456 bytes", "free heap<bytes>", "123456"),
    ("heap=123456 stack=2048", "heap|stack", "123456 2048"),
    ("Free: 123.4KB Used: 45.6KB", "Free<KB>|Used<KB>", "123.4 45.6"),
    ("RSSI=-67dBm SNR=9.5dB", "RSSI<dBm>|SNR<dB>", "-67 9.5"),
    ("rssi: -67, snr: 9.5, freqerr: -1234.5", "rssi|snr|freqerr", "-67 9.5 -1234.5"),
    ("loop time: 1234 us", "loop time<us>", "1234"),
    ("dt=1.234ms fps=60.1", "dt<ms>|fps", "1.234 60.1"),
    ("exec: 12.3us max: 15.6us", "exec<us>|max<us>", "12.3 15.6"),
    ("x:1 y:2 z:3 t:25.3", "x|y|z|t", "1 2 3 25.3"),
    ("X1.0 Y2.0 Z3.0", "X|Y|Z", "1 2 3"),
    ("G1 X1.0 Y2.0 F100", "G|X|Y|F", "1 1 2 100"),
    ("ok T:25.3 /60.0 B:24.1 /0.0 @:0 B@:0", "T[0]|T[1]|B[0]|B[1]", "25.3 60 24.1 0"),
    ("X:0.00 Y:0.00 Z:5.00 E:0.00 Count X:0 Y:0 Z:2000", "X|Y[0]|Z[0]|E|Count X|Y[1]|Z[1]", "0 0 5 0 0 0 2000"),
    ("<Idle|MPos:1.0,2.0,3.{n}|FS:0,0>", "MPos[0]|MPos[1]|MPos[2]|FS[0]|FS[1]", "1 2 3.4 0 0"),
    ("a=1e-3 b=2.5E+4", "a|b", "0.001 25000"),
    ("v=.5 w=-.25", "v|w", "0.5 -0.25"),
    ("v=+0.5 w=-0.25", "v|w", "0.5 -0.25"),
    ("0x1A 0x2B 0x3C", "||", "26 43 60"),
    ("val=0x1F", "val", "31"),
    ("nan,1.0,2.0", "||", "NaN 1 2"),
    ("inf,1.0", "|", "inf 1"),
    ("pos=(1.0, 2.0, 3.{n})", "pos[0]|pos[1]|pos[2]", "1 2 3.4"),
    ("pos=[1.0 2.0 3.{n}]", "pos[0]|pos[1]|pos[2]", "1 2 3.4"),
    ("vel: 1.0 2.0 3.{n} m/s", "vel[0]|vel[1]|vel[2]<m/s>", "1 2 3.4"),
    ("euler: roll 1.0 pitch 2.0 yaw 3.{n}", "euler.roll|euler.pitch|euler.yaw", "1 2 3.4"),
    ("IMU: ax 0.1 ay 0.2 az 9.8", "IMU.ax|IMU.ay|IMU.az", "0.1 0.2 9.8"),
    ("IMU ax=0.1 ay=0.2 az=9.8", "IMU.ax|IMU.ay|IMU.az", "0.1 0.2 9.8"),
    ("[IMU] ax=0.1,ay=0.2\n[MAG] mx=30,my=40", "ax|ay|mx|my", "0.1 0.2 30 40"),
    ("[IMU] 0.1,0.2,9.8\n[BARO] 1013.2,25.3", "IMU[0]|IMU[1]|IMU[2]|BARO[0]|BARO[1]", "0.1 0.2 9.8 1013.2 25.3"),
    ("[IMU0] x=1\n[IMU1] x=2", "IMU0.x|IMU1.x", "1 2"),
    ("S1:123 S2:456", "S1|S2", "123 456"),
    ("Sensor 1: 25.3 C\nSensor 2: 26.1 C", "Sensor 1<C>|Sensor 2<C>", "25.3 26.1"),
    ("Cell 1: 3.70V, Cell 2: 3.71V, Cell 3: 3.69V", "Cell 1<V>|Cell 2<V>|Cell 3<V>", "3.7 3.71 3.69"),
    ("cell1=3.70 cell2=3.71 cell3=3.69", "cell1|cell2|cell3", "3.7 3.71 3.69"),
    ("第1节：3.70V\n第2节：3.71V", "第1节<V>|第2节<V>", "3.7 3.71"),
    ("第1路 电压=3.3 电流=0.5\n第2路 电压=5.0 电流=0.6", "第1路.电压|第1路.电流|第2路.电压|第2路.电流", "3.3 0.5 5 0.6"),
    ("#1: 25.3\n#2: 26.1", "#1|#2", "25.3 26.1"),
    ("T1=25.3 T2=26.1 T3=27.0", "T1|T2|T3", "25.3 26.1 27"),
    ("Zone 1: t=25 h=40\nZone 2: t=26 h=41", "Zone 1.t|Zone 1.h|Zone 2.t|Zone 2.h", "25 40 26 41"),
    ("Burst {i}: 2.5", "Burst", "2.5"),
    ("iteration={i} loss=0.5 acc=0.9", "iteration|loss|acc", "1011 0.5 0.9"),
    ("Epoch {i}/100, loss: 0.5, acc: 0.9", "Epoch[0]|Epoch[1]|loss|acc", "1011 100 0.5 0.9"),
    ("[{i}/100] loss=0.5", "loss", "0.5"),
    ("packet {i} rssi -67 snr 9.5", "packet|rssi|snr", "1011 -67 9.5"),
    ("({i}) temp=25.3", "temp", "25.3"),
    ("{i}: temp=25.3 hum=40", "temp|hum", "25.3 40"),
    ("{i}. temp=25.3", "temp", "25.3"),
    ("{i}) temp=25.3", "temp", "25.3"),
    ("{i} - temp=25.3", "temp", "25.3"),
    ("msg#{i} v=1.5", "v", "1.5"),
    ("cnt={i} v=1.5", "cnt|v", "1011 1.5"),
    ("t={i}ms v=1.5", "t<ms>|v", "1011 1.5"),
    ("t={i} v=1.5", "t|v", "1011 1.5"),
    ("Time: {i} s, Temp: 25.3 C", "Time<s>|Temp<C>", "1011 25.3"),
    ("{i} s 25.3 C", "<s>|<C>", "1011 25.3"),
    ("[{i} ms] temp=25.3", "temp", "25.3"),
    ("[{i}ms] temp=25.3", "temp", "25.3"),
    ("[{i}us] temp=25.3", "temp", "25.3"),
    ("+{i}ms temp=25.3", "temp", "25.3"),
    ("1.0\t\t3.{n}", "|", "1 3.4"),
    ("<Idle|MPos:1.0,2.0,3.{n}|FS:0,0>\n<Run|MPos:1.0,2.0,3.{n}|FS:0,0>", "MPos[0]|MPos[1]|MPos[2]|FS[0]|FS[1]", "1 2 3.4 0 0"),
    ("{\"temp\":\"25.{n}\",\"hum\":\"40\",\"id\":\"007\"}", "temp|hum", "25.4 40"),
    ("RUN,1.0,2.{n}\nSTOP,0,0", "|", "0 0"),
    ("CHG 3.7 1.{n}\nDSG 3.6 -1.{n}", "CHG[0]|CHG[1]|DSG[0]|DSG[1]", "3.7 1.4 3.6 -1.4"),
    ("RUN 1.0 2.{n}", "|", "1 2.4"),
    ("state=RUN rpm=1500\nstate=STOP rpm=0", "rpm", "0"),
    ("[HEAT] 25.3,40\n[COOL] 25.1,41", "|", "25.1 41"),
    ("ALPHA,1.0,2.{n}\nBETA,3.0,4.{n}", "ALPHA[0]|ALPHA[1]|BETA[0]|BETA[1]", "1 2.4 3 4.4"),
    ("$IMU,1.0,2.{n}\n$BAR,3.0,4.{n}", "IMU[0]|IMU[1]|BAR[0]|BAR[1]", "1 2.4 3 4.4"),
    ("I (1{n}) motorL: rpm=100 cur=1.{n}\nI (1{n}) motorR: rpm=200 cur=2.{n}", "motorL.rpm|motorL.cur|motorR.rpm|motorR.cur", "100 1.4 200 2.4"),
    ("I (1{n}) wifi: rssi=-67", "rssi", "-67"),
    ("[LEFT] rpm=100 cur=1.{n}\n[RIGHT] rpm=200 cur=2.{n}", "LEFT.rpm|LEFT.cur|RIGHT.rpm|RIGHT.cur", "100 1.4 200 2.4"),
    ("[LEFT] 100,1.{n}\n[RIGHT] 200,2.{n}", "LEFT[0]|LEFT[1]|RIGHT[0]|RIGHT[1]", "100 1.4 200 2.4"),
    ("[1] 100,1.{n}\n[2] 200,2.{n}", "[1][0]|[1][1]|[2][0]|[2][1]", "100 1.4 200 2.4"),
    ("[0] rpm=100\n[1] rpm=200\n[2] rpm=300", "[0].rpm|[1].rpm|[2].rpm", "100 200 300"),
    ("[{i}] rpm=100 cur=1.{n}", "rpm|cur", "100 1.4"),
    ("[{i}] rpm={i}00", "rpm", "101100"),
    ("#{i} rpm={i}00 cur=1", "rpm|cur", "101100 1"),
    ("left: {\"t\":1.{n}}\nright: {\"t\":2.{n}}", "left.t|right.t", "1.4 2.4"),
    ("Left Motor: rpm=100 cur=1.{n}\nRight Motor: rpm=200 cur=2.{n}", "Left Motor.rpm|Left Motor.cur|Right Motor.rpm|Right Motor.cur", "100 1.4 200 2.4"),
    ("Left rpm=100, cur=1.{n}\nRight rpm=200, cur=2.{n}", "Left.rpm|Left.cur|Right.rpm|Right.cur", "100 1.4 200 2.4"),
    ("左轮 转速=100 电流=1.{n}\n右轮 转速=200 电流=2.{n}", "左轮.转速|左轮.电流|右轮.转速|右轮.电流", "100 1.4 200 2.4"),
    ("左轮，转速=100，电流=1.{n}\n右轮，转速=200，电流=2.{n}", "左轮.转速|左轮.电流|右轮.转速|右轮.电流", "100 1.4 200 2.4"),
    ("low 1.2 high 3.4", "low|high", "1.2 3.4"),
    ("charge 80 discharge 20", "charge|discharge", "80 20"),
    ("count: 12 items", "count", "12"),
    ("水位：3.2米 流速：1.5米/秒", "水位<米>|流速<米/秒>", "3.2 1.5"),
    ("压力=0.35兆帕，温度=80度", "压力<兆帕>|温度<度>", "0.35 80"),
    ("电量:85格", "电量<格>", "85"),
    ("重量：12.5公斤", "重量<公斤>", "12.5"),
    ("计数：12", "计数", "12"),
    ("时间：12秒，速度：3.5米/秒", "时间<秒>|速度<米/秒>", "12 3.5"),
    ("已处理 12 个，剩余 5 个", "已处理<个>|剩余<个>", "12 5"),
    ("A+=12 A-=13 B+=1 B-=2", "A+|A-|B+|B-", "12 13 1 2"),
    ("D+: 3.3 D-: 0.1", "D+|D-", "3.3 0.1"),
    ("3V3: 3.31 5V0: 5.02 VBUS: 5.1", "3V3|5V0|VBUS", "3.31 5.02 5.1"),
    ("1V8=1.79V, 3V3=3.29V", "1V8<V>|3V3<V>", "1.79 3.29"),
    ("-5V: -5.03V", "-5V<V>", "-5.03"),
    ("dT+=0.5", "dT+", "0.5"),
    ("name: John, id: 7, temp: 25.3", "id|temp", "7 25.3"),
    ("The quick brown fox jumps over 13 lazy dogs", "", ""),
    ("Connected to AP, IP: 192.168.1.10", "", ""),
    ("MAC: AA:BB:CC:DD:EE:FF RSSI: -60", "RSSI", "-60"),
    ("Firmware v1.2.3 built 2024-01-01", "", ""),
    ("-----------------------", "", ""),
    ("======= 12 =======", "", ""),
    ("--- temp=25.3 ---", "temp", "25.3"),
    ("*** temp=25.3 ***", "temp", "25.3"),
    ("> temp=25.3", "temp", "25.3"),
    (">> 25.3 40.1", "|", "25.3 40.1"),
    ("# temp=25.3", "temp", "25.3"),
    ("// temp=25.3", "temp", "25.3"),
    ("25.3 # comment 5", "", ""),
    ("temp=25.3 (ok) hum=40 (low)", "temp|hum", "25.3 40"),
    ("temp=25.3 [OK], hum=40 [LOW]", "temp|hum", "25.3 40"),
    ("temp=25.3 (77.5F) hum=40", "temp[0]|temp[1]<F>|hum", "25.3 77.5 40"),
    ("x = 1.0; y = 2.0;", "x|y", "1 2"),
    ("x=1.0;y=2.0;\t", "x|y", "1 2"),
    ("\"x\",\"y\"\n1.0,2.0", "x|y", "1 2"),
    ("\"1.0\",\"2.0\"", "|", "1 2"),
    ("'a':1,'b':2", "a|b", "1 2"),
    ("{a:1,b:2}", "a|b", "1 2"),
    ("{'a':1,'b':2}", "a|b", "1 2"),
    ("{\"a\":1.0,\"b\":[{\"c\":1},{\"c\":2}]}", "a|b[0].c|b[1].c", "1 1 2"),
    ("a:1 , b:2 ,", "a|b", "1 2"),
    ("temp:+25.30", "temp", "25.3"),
    ("temp:0025", "temp", "25"),
    ("pos: x=1.0 y=2.0, vel: x=0.1 y=0.2", "pos.x|pos.y|vel.x|vel.y", "1 2 0.1 0.2"),
    ("pos.x=1.0 pos.y=2.0", "pos.x|pos.y", "1 2"),
    ("pos_x:1.0,pos_y:2.0", "pos_x|pos_y", "1 2"),
    ("roll/pitch/yaw: 1.0/2.0/3.0", "roll/pitch/yaw[0]|roll/pitch/yaw[1]|roll/pitch/yaw[2]", "1 2 3"),
    ("RPY: 1.0 2.0 3.0", "RPY[0]|RPY[1]|RPY[2]", "1 2 3"),
    ("[I2C] addr 0x48 val 253", "addr|val", "72 253"),
    ("ADC1_CH0: 2048 (1.65V)", "ADC1_CH0[0]|ADC1_CH0[1]<V>", "2048 1.65"),
    ("ADC1 CH0 raw=2048 volt=1.65", "ADC1 CH0.raw|ADC1 CH0.volt", "2048 1.65"),
    ("Tset=25.0 Tact=24.5 PWM=128", "Tset|Tact|PWM", "25 24.5 128"),
    ("Speed(rpm)=1500 Torque(Nm)=2.5", "Speed<rpm>|Torque<Nm>", "1500 2.5"),
    ("Speed[rpm]=1500 Torque[Nm]=2.5", "Speed<rpm>|Torque<Nm>", "1500 2.5"),
    ("speed_rpm 1500 torque_nm 2.5", "speed_rpm|torque_nm", "1500 2.5"),
    ("I_a=1.0 I_b=-0.5 I_c=-0.5 θ=1.57", "I_a|I_b|I_c|θ", "1 -0.5 -0.5 1.57"),
    ("Ia:1.0 Ib:-0.5 Ic:-0.5 θe:90°", "Ia|Ib|Ic|θe<°>", "1 -0.5 -0.5 90"),
    ("Uα=1.0 Uβ=-0.5", "Uα|Uβ", "1 -0.5"),
    ("Vq* = 3.2, Vq = 3.1", "Vq*|Vq", "3.2 3.1"),
    ("iq_ref/iq: 1.0/0.98", "iq_ref/iq[0]|iq_ref/iq[1]", "1 0.98"),
    ("vbus=24.1V,ibus=1.2A,pbus=28.9W,eff=95.2%", "vbus<V>|ibus<A>|pbus<W>|eff<%>", "24.1 1.2 28.9 95.2"),
    ("位置:1234 速度:-56 电流:0.78A 温度:45.6℃", "位置|速度|电流<A>|温度<℃>", "1234 -56 0.78 45.6"),
    ("目标=100，实际=98.5，误差=1.5，输出=45%", "目标|实际|误差|输出<%>", "100 98.5 1.5 45"),
    ("目标值100 实际值98.5", "目标值|实际值", "100 98.5"),
    ("pwm(100) enc(98)", "pwm|enc", "100 98"),
    ("kp 1.2 ki 0.5 kd 0.01 target 100 actual 98", "kp|ki|kd|target|actual", "1.2 0.5 0.01 100 98"),
    ("1.0, 2.0, 3.0,", "||", "1 2 3"),
    (",1.0,2.0", "|", "1 2"),
    (" 1.0   2.0   3.0", "||", "1 2 3"),
    ("1.0,2.0;3.0,4.0", "|||", "1 2 3 4"),
    ("1.0e+03,2.0E-02", "|", "1000 0.02"),
    ("-1,-2,-3", "||", "-1 -2 -3"),
    ("25.3V", "<V>", "25.3"),
    ("25.3 V", "<V>", "25.3"),
    ("t+0.5s: 25.3", "", "25.3"),
    ("[  1.234567] temp: 25.3", "temp", "25.3"),
    ("[    0.000000] usb 1-1: new device 5", "", ""),
    ("2024/05/12 12:34:56 temp=25.3", "temp", "25.3"),
    ("12:34:56,25.3,40.1", "|", "25.3 40.1"),
    ("\u{1b}[32mtemp=25.3\u{1b}[0m", "temp", "25.3"),
    ("pm: 1, 2, 3 temp: 25", "pm[0]|pm[1]|pm[2]|temp", "1 2 3 25"),
    ("S:1 V:2.5 A:0.5 W:1.25", "S|V|A|W", "1 2.5 0.5 1.25"),
    ("fps 60 | cpu 12% | mem 34MB", "fps|cpu<%>|mem<MB>", "60 12 34"),
    ("tx=123 rx=456 err=0", "tx|rx|err", "123 456 0"),
    ("tx: 123 pkts, rx: 456 pkts", "tx|rx", "123 456"),
    ("1/2 3/4", "|||", "1 2 3 4"),
    ("GPS: 31.2304,121.4737 alt 12.5m sat 9", "GPS[0]|GPS[1]|alt<m>|sat", "31.2304 121.4737 12.5 9"),
    ("lat:31.2304N lon:121.4737E", "lat<N>|lon<E>", "31.2304 121.4737"),
    ("rate=9600bps size=8bit", "rate<bps>|size<bit>", "9600 8"),
    ("bat 85% 3.95V", "bat[0]<%>|bat[1]<V>", "85 3.95"),
    ("button=1 pressed=0", "button|pressed", "1 0"),
    ("result 0 (success)", "result", "0"),
    ("Done in 12 ms", "", ""),
    ("a|b|c\n1|2|3", "a|b|c", "1 2 3"),
    ("v1=1 v2=2 v3=3", "v1|v2|v3", "1 2 3"),
    ("ch[0]:1 ch[1]:2", "ch[0]|ch[1]", "1 2"),
    ("enc: -123 (-12.3 deg)", "enc[0]|enc[1]<deg>", "-123 -12.3"),
    ("imu.acc: 0.1 0.2 9.8 imu.gyr: 1 2 3", "imu.acc[0]|imu.acc[1]|imu.acc[2]|imu.gyr[0]|imu.gyr[1]|imu.gyr[2]", "0.1 0.2 9.8 1 2 3"),
    ("acc[g]: 0.1 0.2 9.8 gyr[dps]: 1 2 3", "acc[0]<g>|acc[1]<g>|acc[2]<g>|gyr[0]<dps>|gyr[1]<dps>|gyr[2]<dps>", "0.1 0.2 9.8 1 2 3"),
    ("acc 0.1 0.2 9.8 gyr 1 2 3", "acc[0]|acc[1]|acc[2]|gyr[0]|gyr[1]|gyr[2]", "0.1 0.2 9.8 1 2 3"),
    ("acc:0.1,0.2,9.8;gyr:1,2,3", "acc[0]|acc[1]|acc[2]|gyr[0]|gyr[1]|gyr[2]", "0.1 0.2 9.8 1 2 3"),
    ("A=0.1,0.2,9.8 G=1,2,3 M=4,5,6", "A[0]|A[1]|A[2]|G[0]|G[1]|G[2]|M[0]|M[1]|M[2]", "0.1 0.2 9.8 1 2 3 4 5 6"),
    ("temp=\"25.3\" hum=\"40\"", "temp|hum", "25.3 40"),
    ("M1 motor speed=100 temp=30", "M1.motor speed|M1.temp", "100 30"),
    ("5 * 3 = 15", "", ""),
    ("a* 3", "", ""),
];

/// 分包模式：评审中复现过问题的写法
#[rustfmt::skip]
const PACKAGE_REVIEWED: &[Case] = &[
    ("Frame {i}: 1,2,3,{n}", "Frame", "1 2 3 4"),
    ("frame#{i} 1,2,3,{n}", "frame", "1 2 3 4"),
    ("第{i}帧：1,2,3,{n}", "", "1 2 3 4"),
    ("Burst {i}: 1,2,3,{n}", "Burst", "1 2 3 4"),
    ("ch 1: 1,2,{n}\nch 2: 4,5,{n}", "ch 1|ch 2", "1 2 4 / 4 5 4"),
    ("FFT 1024: 1,2,{n}\nFFT 512: 4,5,{n}", "FFT 1024|FFT 512", "1 2 4 / 4 5 4"),
    ("[MAG] 1,2,3\n[PHASE] 10,50,60", "MAG|PHASE", "1 2 3 / 10 50 60"),
    ("[CH1] 1,2,3\n[CH2] 10,50,60", "CH1|CH2", "1 2 3 / 10 50 60"),
    ("[123] [CH1] 1,2,3\n[124] [CH2] 10,50,60", "CH1|CH2", "1 2 3 / 10 50 60"),
];

/// 分包模式：其余写法
#[rustfmt::skip]
const PACKAGE: &[Case] = &[
    ("[M1] 1,2,{n}\n[M2] 3,4,{n}", "M1|M2", "1 2 4 / 3 4 4"),
    ("[M1] cur: 1,2,{n}\n[M2] cur: 3,4,{n}", "M1.cur|M2.cur", "1 2 4 / 3 4 4"),
    ("[LEFT] mag: 1,2,{n}\n[RIGHT] mag: 3,4,{n}", "LEFT.mag|RIGHT.mag", "1 2 4 / 3 4 4"),
    ("LEFT,1,2,{n}\nRIGHT,3,4,{n}", "LEFT|RIGHT", "1 2 4 / 3 4 4"),
    ("RUN,1,2,{n}", "", "1 2 4"),
    ("$FFT,1,2,{n}\n$PHA,1,2,{n}", "FFT|PHA", "1 2 4 / 1 2 4"),
    ("I (123{n}) fft: 1,2,{n}", "fft", "1 2 4"),
    ("[INFO] fft: [1,2,{n}]", "fft", "1 2 4"),
    ("mag=[1 2 {n}] phase=[3 4 {n}]", "mag|phase", "1 2 4 / 3 4 4"),
    ("{\"mag\":[1,2,{n}],\"phase\":[3,4,5]}", "mag|phase", "1 2 4 / 3 4 5"),
    ("RX {\"mag\":[1,2,{n}]}", "mag", "1 2 4"),
    ("{\"seq\":{i},\"mag\":[1,2,{n}]}", "mag", "1 2 4"),
    ("seq={i} mag: 1,2,{n}", "mag", "1 2 4"),
    ("#{i} 1,2,{n}", "", "1 2 4"),
    ("#{i}: 1,2,{n}", "#", "1 2 4"),
    ("[{i}] 1,2,{n}", "", "1 2 4"),
    ("FFT frame {i}: 1,2,{n}", "FFT frame", "1 2 4"),
    ("spectrum_{i}: 1,2,{n}", "spectrum", "1 2 4"),
    ("spectrum_{i} = [1,2,{n}]", "spectrum", "1 2 4"),
    ("t={i}ms fft: 1,2,{n}", "fft", "1 2 4"),
    ("{i}ms: 1,2,{n}", "", "1 2 4"),
    ("{i}: 1,2,{n}", "", "1 2 4"),
    ("ch1: 1,2,{n}\nch2: 1,2,{n}\nch3: 5,6,{n}", "ch1|ch2|ch3", "1 2 4 / 1 2 4 / 5 6 4"),
    ("bin1: 1,2,{n}\nbin2: 1,2,{n}", "bin1|bin2", "1 2 4 / 1 2 4"),
    ("[FFT] ch1: 1,2,{n}\n[FFT] ch2: 1,2,{n}", "ch1|ch2", "1 2 4 / 1 2 4"),
    ("频谱：1，2，{n}", "频谱", "1 2 4"),
    ("第1路：1,2,{n}\n第2路：1,2,{n}", "第1路|第2路", "1 2 4 / 1 2 4"),
    ("第{i}次采样：1,2,{n}", "采样", "1 2 4"),
    ("1;2;{n}", "", "1 2 4"),
    ("1 2 {n}", "", "1 2 4"),
    ("1\t2\t{n}", "", "1 2 4"),
    ("1|2|{n}|", "", "1 2 4"),
    ("{1,2,{n}}", "", "1 2 4"),
    ("<1,2,{n}>", "", "1 2 4"),
    ("float data[4] = {1,2,3,{n}};", "float data[4]", "1 2 3 4"),
    ("[00:00:12] 1,2,{n}", "", "1 2 4"),
    (">fft:1,2,{n}", "fft", "1 2 4"),
    (">wave:0:1;1:2;2:{n}|g", "wave", "1 2 4"),
    ("FFT 256 Hann: 1,2,{n}", "Hann", "1 2 4"),
    ("FFT(1024): 1,2,{n}", "FFT(1024)", "1 2 4"),
    ("FFT peak=50Hz mag: 1,2,{n}", "mag", "1 2 4"),
    ("电机1 电流: 1,2,{n}\n电机2 电流: 1,2,{n}", "电机1 电流|电机2 电流", "1 2 4 / 1 2 4"),
    ("M1.iq: 1,2,{n}\nM2.iq: 1,2,{n}", "M1.iq|M2.iq", "1 2 4 / 1 2 4"),
    ("wave A: 1,2,{n}\nwave B: 1,2,{n}", "wave A|wave B", "1 2 4 / 1 2 4"),
    ("A: 1,2,{n} B: 3,4,5", "A|B", "1 2 4 / 3 4 5"),
    ("temp=25.3\nfft: 1,2,{n}", "fft", "1 2 4"),
    ("mag (dB): -10,-20,-{n}", "mag<dB>", "-10 -20 -4"),
    ("1.0V,2.0V,{n}V", "<V>", "1 2 4"),
    ("LEFT {i}: 1,2,{n}\nRIGHT {i}: 1,2,{n}", "LEFT|RIGHT", "1 2 4 / 1 2 4"),
    ("buf{i}: 1,2,{n}", "buf", "1 2 4"),
];

/// 第三轮评审中出错的写法：同一行里的几个量必须分得开，名字宁长勿丢；
/// 通道一栏为空的是不画的行（十六进制转储、崩溃现场、说不清的短句）
#[rustfmt::skip]
const STREAM_KEPT_APART: &[Case] = &[
    ("CH1: 12.05 V 1.50 A\nCH2: 5.02 V 0.30 A", "CH1[0]<V>|CH1[1]<A>|CH2[0]<V>|CH2[1]<A>", "12.05 1.5 5.02 0.3"),
    ("Out: 12.0 V 1.5 A {n} W", "Out[0]<V>|Out[1]<A>|Out[2]<W>", "12 1.5 4"),
    ("motor: 1500 rpm 2.3 A", "motor[0]<rpm>|motor[1]<A>", "1500 2.3"),
    ("Power: 14 W 15 VA {n} var", "Power[0]<W>|Power[1]<VA>|Power[2]<var>", "14 15 4"),
    ("Temperature: 25 °C 40 %", "Temperature[0]<°C>|Temperature[1]<%>", "25 40"),
    ("Bus: 24.1 V 3.2 A", "Bus[0]<V>|Bus[1]<A>", "24.1 3.2"),
    ("T: 25.3 H 48.2 %", "T|H<%>", "25.3 48.2"),
    ("PID: Max output: 100\nPID: Min output: -20", "PID.Max output|PID.Min output", "100 -20"),
    ("BMS: Pack voltage: 48.1 V\nBMS: Cell voltage: 3.7 V", "BMS.Pack voltage<V>|BMS.Cell voltage<V>", "48.1 3.7"),
    ("[I] Motor: Left speed: 1500\n[I] Motor: Right speed: 12", "Motor.Left speed|Motor.Right speed", "1500 12"),
    ("Sensor: Room temp: 1, Sensor: Tank temp: 2", "Sensor.Room temp|Sensor.Tank temp", "1 2"),
    ("Power: Input Voltage = 12 V, Output Voltage = 5 V", "Power.Input Voltage<V>|Power.Output Voltage<V>", "12 5"),
    ("ADC: Channel 1: 812\nADC: Channel 2: 455", "ADC.Channel 1|ADC.Channel 2", "812 455"),
    ("Temps: Core 1: 45.5, Core 2: 46.1", "Temps.Core 1|Temps.Core 2", "45.5 46.1"),
    ("ADC: ch 1: 1.2, ch 2: 3.4", "ADC.ch 1|ADC.ch 2", "1.2 3.4"),
    ("温度2{n}度湿度60%", "温度<度>|湿度<%>", "24 60"),
    ("温度25.{n}度湿度61.2%", "温度<度>|湿度<%>", "25.4 61.2"),
    ("T25.{n}H60.1", "T|H", "25.4 60.1"),
    ("T2{n}.5CH60.1%", "T<C>|H<%>", "24.5 60.1"),
    ("温度:2{n}度湿度:64%", "温度<度>|湿度<%>", "24 64"),
    ("Humidity: 40.0 %\tTemperature: 25.3 *C 77.5 *F\tHeat index: 25.1 *C 77.2 *F", "Humidity<%>|Temperature[0]<C>|Temperature[1]<F>|Heat index[0]<C>|Heat index[1]<F>", "40 25.3 77.5 25.1 77.2"),
    ("Temperature: 25.3 *C  Humidity: 40 %", "Temperature<C>|Humidity<%>", "25.3 40"),
    ("BME680: 25.3 *C, 1013.2 hPa, 40 %, 12.3 KOhms", "BME680[0]<C>|BME680[1]<hPa>|BME680[2]<%>|BME680[3]<KOhms>", "25.3 1013.2 40 12.3"),
    ("100{n},RUN,12.1,3.2", "||", "1004 12.1 3.2"),
    ("14.1,-2.7,OK", "|", "14.1 -2.7"),
    ("14.{n},CV,-2.7", "|", "14.4 -2.7"),
    ("BMS,PACK,48.1,1.2\nBMS,CELL,3.7,0.1", "BMS,PACK[0]|BMS,PACK[1]|BMS,CELL[0]|BMS,CELL[1]", "48.1 1.2 3.7 0.1"),
    ("Vbus,24.1,V", "Vbus<V>", "24.1"),
    ("2024-05-12,12:34:56,25.3,48", "|", "25.3 48"),
    ("Motor A - speed: 1500, current: 2.3\nMotor B - speed: 900, current: 1.1", "Motor A.speed|Motor A.current|Motor B.speed|Motor B.current", "1500 2.3 900 1.1"),
    ("Motor 1 - speed: 1500\nMotor 2 - speed: 900", "Motor 1.speed|Motor 2.speed", "1500 900"),
    ("CH1 - V: 12 I: 1\nCH2 - V: 5 I: 1", "CH1.V|CH1.I|CH2.V|CH2.I", "12 1 5 1"),
    ("CH1 > V: 12\nCH2 > V: 5", "CH1.V|CH2.V", "12 5"),
    ("CH1 => V=12 I=1\nCH2 => V=5 I=1", "CH1.V|CH1.I|CH2.V|CH2.I", "12 1 5 1"),
    ("Vin -> Vout: 3", "Vout", "3"),
    ("1#电机 转速=1500\n2#电机 转速=900", "1#电机 转速|2#电机 转速", "1500 900"),
    ("RX: 01 03 04 00 1A 00 34 7F 84\nT=2{n}.3", "T", "24.3"),
    ("Send: 01 03 00 00 00 02 C4 0B\nUID: 04 A3 2F 1B\nrx data: 5A A5 07 82\nbuf=01 0A 1F", "", ""),
    ("RTC: 12 05 09\ntemps: 20 21 22 24", "RTC[0]|RTC[1]|RTC[2]|temps[0]|temps[1]|temps[2]|temps[3]", "12 5 9 20 21 22 24"),
    ("Motor 1 speed: 1500, Motor 2 speed: 900", "Motor 1 speed|Motor 2 speed", "1500 900"),
    ("Motor1 Speed: 1500 RPM  Motor2 Speed: 12 RPM", "Motor1 Speed<RPM>|Motor2 Speed<RPM>", "1500 12"),
    ("CPU0 load 12.5 %, CPU1 load 30.1 %", "CPU0 load<%>|CPU1 load<%>", "12.5 30.1"),
    ("Motor1 speed: 1500, current: 2.1", "Motor1.speed|Motor1.current", "1500 2.1"),
    ("M1/speed: 1500 M2/speed: 900", "M1/speed|M2/speed", "1500 900"),
    ("U1/V=12.1 I1/A=0.3", "U1/V|I1/A", "12.1 0.3"),
    ("CH1/mV: 14, CH2/mV: 3", "CH1/mV|CH2/mV", "14 3"),
    ("电压1/V：12", "电压1/V", "12"),
    ("T0/T1/T2: 1/2/3", "T0/T1/T2[0]|T0/T1/T2[1]|T0/T1/T2[2]", "1 2 3"),
    ("AIN0/GND = 0.3 V", "AIN0/GND<V>", "0.3"),
    ("1#温度: 25.3℃ 2#温度: 26.1℃", "1#温度<℃>|2#温度<℃>", "25.3 26.1"),
    ("1#温度: 25.3℃\n2#温度: 26.1℃", "1#温度<℃>|2#温度<℃>", "25.3 26.1"),
    ("[temp: 25.3] [hum: 40]", "temp|hum", "25.3 40"),
    ("[temp:25.3][hum:40]", "temp|hum", "25.3 40"),
    ("[speed 1500] [cur 0.3]", "speed|cur", "1500 0.3"),
    ("[speed 1500rpm] [cur 0.3]", "speed<rpm>|cur", "1500 0.3"),
    ("[CPU 0] [tid 12] temp: 25", "tid 12.temp", "25"),
    ("[tid: 5] temp: 25", "temp", "25"),
    ("[main.c:123] temp: 25", "temp", "25"),
    ("ts=2024-05-12T12:34:56Z temp=25.3", "temp", "25.3"),
    ("time: 2024-05-12T12:34:56, temp: 25.3", "temp", "25.3"),
    ("ts=2024-05-12T12:34:56+08:00 temp=25.3", "temp", "25.3"),
    ("Voltage: 12.1 Volts Current: 0.3 Amps Power: 3 Watts", "Voltage<Volts>|Current<Amps>|Power<Watts>", "12.1 0.3 3"),
    ("Angle: 14 degrees Rate: 0.3 deg/s", "Angle<degrees>|Rate<deg/s>", "14 0.3"),
    ("Time: 1500 seconds Temp: 25 celsius", "Time<seconds>|Temp<celsius>", "1500 25"),
    ("Height: 14 meters Speed: 3 knots", "Height<meters>|Speed<knots>", "14 3"),
    ("Freq: 50 Hertz Duty: 45 percent", "Freq<Hertz>|Duty<percent>", "50 45"),
    ("acc=[0.1,0.2,9.8]g gyr=[1,2,3]dps", "acc[0]<g>|acc[1]<g>|acc[2]<g>|gyr[0]<dps>|gyr[1]<dps>|gyr[2]<dps>", "0.1 0.2 9.8 1 2 3"),
    ("Mag: [14, -2, 3] uT", "Mag[0]<uT>|Mag[1]<uT>|Mag[2]<uT>", "14 -2 3"),
    ("Left front wheel motor speed: 1500\nRight front wheel motor speed: 12", "Left front wheel motor speed|Right front wheel motor speed", "1500 12"),
    ("Task stack high water mark: 1568\nTask heap low water mark: 900", "Task stack high water mark|Task heap low water mark", "1568 900"),
    ("Total bytes sent to server: 100\nTotal bytes received from server: 12", "Total bytes sent to server|Total bytes received from server", "100 12"),
    ("pack 12.1V 3.2A soc 80%", "pack[0]<V>|pack[1]<A>|soc<%>", "12.1 3.2 80"),
    ("acc 0.1 0.2 9.8 temp 25", "acc[0]|acc[1]|acc[2]|temp", "0.1 0.2 9.8 25"),
    ("speed set point 100 speed feedback 98", "", ""),
    ("[0]=812 [1]=455", "[0]|[1]", "812 455"),
    ("adc: [0]=812 [1]=455", "adc[0]|adc[1]", "812 455"),
    ("[0] rpm=100", "rpm", "100"),
    ("[MODE1] v=5 i=2\n[MODE2] v=5 i=2", "v|i", "5 2"),
    ("State1 v=5 i=2\nState2 v=5 i=2", "v|i", "5 2"),
    ("Gear1,5,2\nGear2,5,2", "|", "5 2"),
    ("模式1 速度=5 电流=2\n模式2 速度=5 电流=2", "速度|电流", "5 2"),
    ("档位1，速度=5，电流=2\n档位2，速度=5，电流=2", "速度|电流", "5 2"),
    ("S1,5,2\nS2,5,2", "S1[0]|S1[1]|S2[0]|S2[1]", "5 2 5 2"),
    ("state1=3 state2=4", "state1|state2", "3 4"),
    ("Phase1 V=220 I=1\nPhase2 V=221 I=1", "Phase1.V|Phase1.I|Phase2.V|Phase2.I", "220 1 221 1"),
    ("PC      : 0x400d1234  PS      : 0x00060730  A0      : 0x800d1234\ntemp=2{n}\nBacktrace: 0x400d1231:0x3ffb1f90 0x400d1231:0x3ffb1f90\nCore  1 register dump:", "temp", "24"),
    ("R0  = 0x00000000\nstatus=0x00000001 v=1", "status|v", "1 1"),
    ("t,20,STOP", "", ""),
    ("5,\"RUN\",25.3", "|", "5 25.3"),
    ("3，25.3，正常", "|", "3 25.3"),
    ("| {i} | 25.3 | OK |", "|", "1011 25.3"),
    ("[M] {i},25.3,OK", "|", "1011 25.3"),
    ("12:00:01,25.3,OK", "", "25.3"),
    ("1 25 OK", "", ""),
    ("ACK,1,OK\nLED,3,on", "", ""),
    ("5;AUTO;25.3;1", "||", "5 25.3 1"),
];

/// 数组前面带参数的包头
#[rustfmt::skip]
const PACKAGE_PARAMETERS: &[Case] = &[
    ("FFT N=4 fs=1000: 1,2,3,{n}", "FFT", "1 2 3 4"),
    ("len=4: 1,2,3,{n}", "", "1 2 3 4"),
    ("FFT (4 pts): 1,2,3,{n}", "FFT", "1 2 3 4"),
    ("FFT 4 pts: 1,2,3,{n}", "FFT", "1 2 3 4"),
    ("wave(23.7{n}V): 1,2,3", "wave", "1 2 3"),
    ("RX: 01 03 04 00 1A 00 34 7F 84", "", ""),
    ("FFT 1024: 1,2,3,{n}\nFFT(1024): 1,2,{n}\nfft=[1,2,3] phase=[1,2,3]", "FFT 1024|FFT(1024)|fft|phase", "1 2 3 4 / 1 2 4 / 1 2 3 / 1 2 3"),
    ("FFT peak=50Hz mag: 1,2,{n}", "mag", "1 2 4"),
    ("FFT N=4: 1,ERR,3", "", ""),
    ("wave(12.3V): 1,2,{n}\n[M1] FFT N=4: 1,2,3", "wave|M1.FFT", "1 2 4 / 1 2 3"),
    ("FFT 512: 1,2,3\nFFT 1024: 1,2,3,4", "FFT 512|FFT 1024", "1 2 3 / 1 2 3 4"),
];

/// 仿真固件跑出来的问题：两个量被并进一条线，或一个信号裂成两个通道
#[rustfmt::skip]
const STREAM_FIRMWARE: &[Case] = &[
    // 收发是两个量；高低、正反转、充放电分两行写时与状态字分不清，画进同一个通道
    ("TX rate: 1{n}\nRX rate: 5{n}", "TX rate|RX rate", "14 54"),
    ("HIGH limit: 1{n}\nLOW limit: 5{n}", "limit", "54"),
    ("HIGH limit: 30 LOW limit: 1{n}", "HIGH limit|LOW limit", "30 14"),
    ("CCW speed: 1{n}\nCW speed: 5{n}", "speed", "54"),
    ("充电 电流: 1{n}\n放电 电流: 5{n}", "电流", "54"),
    ("RUN speed=1{n}\nSTOP speed=0", "speed", "0"),
    ("加热中，温度：1{n}\n保温中，温度：5{n}", "温度", "54"),
    // 日志标签后面还有一层来源：两个标签合起来命名
    ("I ({i}) app: ACC,1{n},2\nI ({i}) app: GYR,5{n},6", "app.ACC[0]|app.ACC[1]|app.GYR[0]|app.GYR[1]", "14 2 54 6"),
    ("[app] LEFT, rpm=1{n}\n[app] RIGHT, rpm=5{n}", "app.LEFT.rpm|app.RIGHT.rpm", "14 54"),
    ("[LEFT] ACC,1{n},2\n[RIGHT] ACC,5{n},6", "LEFT.ACC[0]|LEFT.ACC[1]|RIGHT.ACC[0]|RIGHT.ACC[1]", "14 2 54 6"),
    ("I ({i}) app: [1] temp=1{n}\nI ({i}) app: [2] temp=5{n}", "temp", "54"),
    ("I ({i}) app: #1 temp=1{n}\nI ({i}) app: #2 temp=5{n}", "temp", "54"),
    ("I ({i}) app: [{i}] temp=1{n}", "temp", "14"),
    ("[LEFT] [{i}] temp=1{n}\n[RIGHT] [{i}] temp=5{n}", "LEFT.temp|RIGHT.temp", "14 54"),
    ("I ({i}) app: 【电机1】rpm=1{n}\nI ({i}) app: 【电机2】rpm=5{n}", "电机1.rpm|电机2.rpm", "14 54"),
    ("[{i}00] [#1] rpm=1{n}\n[{i}50] [#2] rpm=5{n}", "[#1].rpm|[#2].rpm", "14 54"),
    // 设备标号后面是它的状态
    ("M1: RUN, rpm=1{n}\nM2: STOP, rpm=5{n}", "M1.rpm|M2.rpm", "14 54"),
    ("M1: RUN, rpm=1{n}\nM2: ERR, rpm=5{n}", "M1.rpm|M2.rpm", "14 54"),
    ("M1: RUN, kp2=1{n}\nM2: RUN, kp2=5{n}", "M1.kp2|M2.kp2", "14 54"),
    ("左轮: RUN, rpm=1{n}\n右轮: STOP, rpm=5{n}", "rpm", "54"),
    ("node 1, rpm=1{n}\nnode 2, rpm=5{n}", "node 1.rpm|node 2.rpm", "14 54"),
    ("SW1: ON, SW2: OFF, temp=1{n}", "temp", "14"),
    ("state: RUN, x=1{n}\nstate: STOP, x=5{n}", "x", "54"),
    ("pump: ON, temp=1{n}\npump: OFF, temp=5{n}", "temp", "54"),
    // 同名、量纲不同
    ("Battery: 3.7{n} V\nBattery: 8{n} %", "Battery<V>|Battery (%)<%>", "3.74 84"),
    ("Ambient = 23.{n}*C\tObject = 21*C\nAmbient = 73.{n}*F\tObject = 70*F", "Ambient<C>|Object<C>|Ambient (F)<F>|Object (F)<F>", "23.4 21 73.4 70"),
    // 命令行提示符后面的日志
    ("I ({i}) foc: speed=1{n}\nesp32> I ({i}) foc: speed=2{n}", "speed", "24"),
    ("uart:~$ [00:00:01.054,167] <inf> motor: rpm: 1{n}\n[00:00:01.054,267] <inf> motor: rpm: 2{n}", "rpm", "24"),
    ("CH1 > V: 1{n}", "CH1.V", "14"),
    // ESPHome 的 `[组件:源码行号]`；数据写在括号里的照画
    ("[12:34:51][D][sensor:094]: temp=2{n}", "temp", "24"),
    ("[speed:150{n}] cur=1.2", "speed|cur", "1504 1.2"),
    ("[temp:2{n}] [hum:41]", "temp|hum", "24 41"),
    // 紧跟单位的 nan / inf
    ("alt=1{n}.2m v=1\nalt=nanm v=2", "alt<m>|v", "NaN 2"),
    ("vz=1{n}m/s var=5\nvz=-infm/s var=6", "vz<m/s>|var", "-inf 6"),
    ("1.{n}V,2.0A\nnanV,3.{n}A", "<V>|<A>", "NaN 3.4"),
    ("nano: {n} info=1", "nano|info", "4 1"),
    // 小节标题不进名字
    ("Accel:\n  X: 1{n}\n  Y: 2{n}\nGyro:\n  X: 9{n}\n  Y: 8{n}", "X|Y", "94 84"),
    ("Status:\n  temp: 1{n}\n  hum: 2{n}", "temp|hum", "14 24"),
    // 隔着空格的括号里是说明，会变，不进名字
    ("Temp (inside): 2{n}, Temp (outside): 1{n}", "Temp[0]|Temp[1]", "24 14"),
    ("Speed (left): 2{n}", "Speed", "24"),
    ("Scaled. Acc (mg) [ 1{n}, 2, 3 ], Gyr (DPS) [ 1, 2{n}, 3 ]", "Acc[0]<mg>|Acc[1]<mg>|Acc[2]<mg>|Gyr[0]<DPS>|Gyr[1]<DPS>|Gyr[2]<DPS>", "14 2 3 1 24 3"),
    // 启动 ROM、CAN 转储、日志库自带的字段
    ("ho 0 tail 12 room 4\nload:0x40080400,len:1{n}", "", ""),
    ("can0  180   [8]  2A 41 22 1{n} 0F 00 11 22", "", ""),
    ("I/sensor [2024-05-01 12:00:0{n}.111 pid:1008 tid:24] temp:1{n}", "temp", "14"),
    // 单位
    ("1{n}in, 27{n}cm", "<in>|<cm>", "14 274"),
    ("pressure: 101{n} mb, 29.{n} inHg", "pressure[0]<mb>|pressure[1]<inHg>", "1014 29.4"),
    ("ERR\t{n}\nV\t1280{n}", "|V", "4 12804"),
    // `|` 与逗号一样结束一组，后面的归整行
    ("IMU: ax=1{n} | temp=25\nIMU: temp=26", "IMU.ax|temp|IMU.temp", "14 25 26"),
    ("M1 V: 1{n} | I: 2\nM2 V: 5{n} | I: 3", "M1.V|M1.I|M2.V|M2.I", "14 2 54 3"),
];

/// 分包：名字、标签与坏字符
#[rustfmt::skip]
const PACKAGE_FIRMWARE: &[Case] = &[
    ("FFT:1024:1,2,{n}\nPHA:1024:3,4,{n}", "FFT|PHA", "1 2 4 / 3 4 4"),
    ("CH1:4:1,2,{n}\nCH2:4:3,4,{n}", "CH1|CH2", "1 2 4 / 3 4 4"),
    ("adc[0]:3:1,2,{n}\nadc[1]:3:3,4,{n}", "adc[0]|adc[1]", "1 2 4 / 3 4 4"),
    ("FFT:len=3:1,2,{n}\nPHA:len=3:3,4,{n}", "FFT|PHA", "1 2 4 / 3 4 4"),
    ("len:3:1,2,{n}", "", "1 2 4"),
    ("seq:{i}:1,2,{n}", "", "1 2 4"),
    ("[0] 1,2,{n}\n[1] 3,4,{n}", "", "3 4 4"),
    ("0: 1,2,{n}\n1: 3,4,{n}", "", "3 4 4"),
    ("#0 1,2,{n}\n#1 3,4,{n}", "", "3 4 4"),
    ("[fft/re] 1,2,{n}\n[fft/im] 3,4,{n}", "", "3 4 4"),
    ("[ADC1:CH0] 1,2,{n}\n[ADC1:CH1] 3,4,{n}", "", "3 4 4"),
    ("[{i}] 1,2,{n}", "", "1 2 4"),
    ("[main.c:123] 1,2,{n}\n[main.c:130] 3,4,{n}", "", "3 4 4"),
    ("Acc (mg) [ 1, 2, {n} ], Gyr (dps) [ 4, 5, {n} ]", "Acc<mg>|Gyr<dps>", "1 2 4 / 4 5 4"),
    ("[1.5 2.5 {n}\n 4.5 5.5 6.5\n 7.5 8.5]", "", ""),
    ("FFT: [1.5,2.5,{n},\n 4.5,5.5,6.5,\n 7.5,8.5]", "", ""),
    ("{1,2,{n},\n4,5,6,\n7,8,9\n};\n1,2,{n}", "", "1 2 4"),
    ("A:1005,20\x0005,3005,{n}\nA:1,2,{n}", "A", "1 2 4"),
    ("A:1005,6s.000,3005,{n}\nA:1,2,{n}", "A", "1 2 4"),
];

fn expand(line: &str, rounds: u64) -> String {
    (0..rounds)
        .map(|k| {
            line.replace("{i}", &(1000 + k).to_string())
                .replace("{n}", &(k % 7).to_string())
                + "\n"
        })
        .collect()
}

fn label(p: &dyn maxcom_core::plot::parser::FrameParser) -> String {
    join(
        p.channels().into_iter().map(|c| match c.unit.as_str() {
            "" => c.name,
            unit => format!("{}<{unit}>", c.name),
        }),
        "|",
    )
}

/// 送入整段文本，返回通道与最后一帧
fn settle(make: &impl Fn() -> Parser, text: &str) -> (String, String) {
    let mut p = make();
    let mut row = Vec::new();
    let mut arrays: Vec<Vec<f64>> = Vec::new();
    for e in feed(p.as_mut(), text.as_bytes()) {
        match e {
            PlotEvent::Row(r) => row = r,
            PlotEvent::Package { channel, data } => {
                arrays.resize(arrays.len().max(channel + 1), Vec::new());
                arrays[channel] = data;
            }
            PlotEvent::Relayout => {
                row.clear();
                arrays.clear();
            }
        }
    }
    let last = if arrays.is_empty() { vec![row] } else { arrays };
    let last = join(last.iter().map(|r| join(r.iter(), " ")), " / ");
    (label(p.as_ref()), last)
}

fn check(delimiter: &str, cases: &[Case], split: AsciiSplit) {
    for (line, channels, last) in cases {
        let make = || parser(delimiter, None, split, 0);
        let text = expand(line, 12);
        let got = settle(&make, &text);
        assert_eq!(got, (channels.to_string(), last.to_string()), "{line:?}");
        let whole = whole_outcome(&make, text.as_bytes());
        assert_random_chunks(line, &make, text.as_bytes(), &whole, 1, 1);
        assert_random_chunks(line, &make, text.as_bytes(), &whole, 2, 24);
    }
}

#[test]
fn stream_lines() {
    check("", STREAM_REVIEWED, AsciiSplit::Channel);
    check("", STREAM, AsciiSplit::Channel);
    check("", STREAM_KEPT_APART, AsciiSplit::Channel);
    check("", STREAM_FIRMWARE, AsciiSplit::Channel);
}

#[test]
fn package_lines() {
    check("", PACKAGE_REVIEWED, AsciiSplit::Package);
    check("", PACKAGE, AsciiSplit::Package);
    check("", PACKAGE_PARAMETERS, AsciiSplit::Package);
    check("", PACKAGE_FIRMWARE, AsciiSplit::Package);
}

/// 手选逗号时结果不变
#[test]
fn explicit_comma_agrees_with_auto() {
    check(",", STREAM_REVIEWED, AsciiSplit::Channel);
    check(",", STREAM_KEPT_APART, AsciiSplit::Channel);
    check(",", PACKAGE_REVIEWED, AsciiSplit::Package);
    check(",", PACKAGE_PARAMETERS, AsciiSplit::Package);
}

/// 逐行比对：通道、各帧、错误数；`None` = 缺测
fn sequence(delimiter: &str, lines: &[&str], channels: &str, want: &[&str], errors: u64) {
    let make = || stream(delimiter);
    let text = lines.join("\n") + "\n";
    let mut p = make();
    let rows = feed(p.as_mut(), text.as_bytes());
    let rows: Vec<String> = rows
        .iter()
        .map(|e| match e {
            PlotEvent::Row(r) => join(r.iter(), " "),
            PlotEvent::Relayout => "relayout".into(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(label(p.as_ref()), channels, "{lines:?}");
    assert_eq!(rows, want, "{lines:?}");
    assert_eq!(p.error_count(), errors, "{lines:?}");
    assert_chunking_invariant(&text, make, text.as_bytes());
}

/// 小节、标签、状态字一类的判断要看好几行：已有的历史仍在，切块方式不影响结果
#[test]
fn firmware_sequences() {
    // 已在画无名列，才出现同样多个词的一行：可能只是一句话，已有的列不改名、不断开
    for text in ["Vq,Vd", "sd,mounted", "key,pressed"] {
        sequence(
            "",
            &["1,2", "4,5", "2,3", text, "7,8", text, "8,9", "9,1", "1,2"],
            "|",
            &["1 2", "4 5", "2 3", "7 8", "8 9", "9 1", "1 2"],
            0,
        );
    }
    // 表头没等到印证，等着的行照旧画进原来的列
    sequence(
        "",
        &[
            "1,2", "Vq,Vd", "7,8", "1,2,3", "Vq,Vd", "8,9", "1,2,3", "3,4",
        ],
        "|",
        &["1 2", "7 8", "8 9", "3 4"],
        2,
    );
    // 正文为空的日志不是小标题；同一单位的两种写法不拆通道
    sequence(
        "",
        &["I (1) app: ", "85.3,2", "I (2) app: ", "85.4,3"],
        "|",
        &["85.3 2", "85.4 3"],
        0,
    );
    sequence(
        "",
        &["T: 2.5 N.m", "T: 2.6 Nm"],
        "T<N.m>",
        &["2.5", "2.6"],
        0,
    );
    sequence("", &["T: 25 度", "T: 26 ℃"], "T<度>", &["25", "26"], 0);
    // 一句带逗号的话不是表头
    sequence(
        "",
        &["1,2", "4,5", "Motor started, ready", "7,8", "8,9", "9,1"],
        "|",
        &["1 2", "4 5", "7 8", "8 9", "9 1"],
        0,
    );
    // 横幅与带编号的菜单不是表
    sequence(
        "",
        &[
            "STM32 Bootloader Menu",
            "1 Download image",
            "2 Upload image",
            "speed=1",
            "speed=2",
        ],
        "speed",
        &["1", "2"],
        0,
    );
    // 值变宽、对齐的空格变少，名字不变
    sequence(
        "",
        &[
            "Bus Voltage= 9.3 I=1",
            "Bus Voltage=11.3 I=1",
            "Bus Voltage= 9.4 I=1",
        ],
        "Bus Voltage|I",
        &["9.3 1", "11.3 1", "9.4 1"],
        0,
    );
}

/// 接入时正打印到半行：下一行一到就撤回，不留幽灵通道，也不丢后面的行
#[test]
fn cut_first_line_is_withdrawn() {
    for d in ["", ","] {
        sequence(
            d,
            &["85,15", "1000,985,15", "1001,985,15"],
            "||",
            &["85 15", "relayout", "1000 985 15", "1001 985 15"],
            0,
        );
        sequence(
            d,
            &["m=1505,cur=2.3", "rpm=1505,cur=2.3", "rpm=1506,cur=2.3"],
            "rpm|cur",
            if d.is_empty() {
                &["1505 2.3", "1506 2.3"]
            } else {
                &["1505 2.3", "relayout", "1505 2.3", "1506 2.3"]
            },
            0,
        );
    }
    sequence(
        "",
        &["0.2, 9.8", "acc: 0.1, 0.2, 9.8", "acc: 0.1, 0.2, 9.9"],
        "acc[0]|acc[1]|acc[2]",
        &["0.2 9.8", "relayout", "0.1 0.2 9.8", "0.1 0.2 9.9"],
        0,
    );
    // 每行都以分隔符开头、或首行本来就完整：不撤
    sequence("", &["|1|2|", "|1|3|"], "|", &["1 2", "1 3"], 0);
    sequence("", &["3,4,5"], "||", &["3 4 5"], 0);
}

/// 每一处切断都不能留下残行的通道
#[test]
fn any_cut_leaves_only_the_real_channels() {
    for (split, line) in [
        (AsciiSplit::Channel, "acc: 10.5, -20.5, 30.5, temp: 25.5"),
        (AsciiSplit::Channel, "10.5,-20.5,30.5"),
        (AsciiSplit::Channel, "[M1] rpm=1500 cur=2.5"),
        (AsciiSplit::Package, "FFT:10.5,-20.5,30.5,40.5"),
        (AsciiSplit::Package, "mag=[1.5,2.5,3.5] phase=[4.5,5.5,6.5]"),
        (AsciiSplit::Package, "10.5,-20.5,30.5,40.5"),
    ] {
        let make = || parser("", None, split, 0);
        let clean = settle(&make, &expand(line, 6));
        for cut in 1..line.len() {
            for again in ["reset", "forget"] {
                let mut p = make();
                feed(p.as_mut(), expand(line, 3).as_bytes());
                match again {
                    "reset" => p.reset(),
                    _ => drop(p.forget()),
                }
                feed(p.as_mut(), format!("{}\n", &line[cut..]).as_bytes());
                feed(p.as_mut(), expand(line, 6).as_bytes());
                assert_eq!(label(p.as_ref()), clean.0, "{:?} {again}", &line[cut..]);
            }
        }
    }
}

#[test]
fn cut_first_package_is_withdrawn() {
    let run = |lines: &str| {
        let make = || package("", 0);
        assert_chunking_invariant(lines, make, lines.as_bytes());
        let mut p = make();
        let relayouts = feed(p.as_mut(), lines.as_bytes())
            .iter()
            .filter(|e| matches!(e, PlotEvent::Relayout))
            .count();
        (settle(&make, lines).0, relayouts)
    };
    let one = "FFT:1.5,2.5,3.5,4.5\n";
    assert_eq!(run(&format!(".5,3.5,4.5\n{one}{one}")), ("FFT".into(), 1));
    // 同一个无名通道：完整的一组随即盖掉它，不必重来
    assert_eq!(run("3,4\n1,2,3,4\n1,2,3,4\n"), (String::new(), 0));
    assert_eq!(run("FFT:1,2,3\nPHASE:1,2,3\n"), ("FFT|PHASE".into(), 0));
}

/// 明确没有读数的格子是断点：不沿用旧值，不改变列数，也不登记新通道
#[test]
fn missing_values_are_gaps() {
    for d in ["", ","] {
        sequence(
            d,
            &[
                "time,temp,hum",
                "0,25.5,48",
                "1,25.5,48",
                "2,,48",
                "3,,48",
                "4,,48",
                "5,,48",
                "6,,48",
                "7,ERR,48",
                "8,--,48",
                "9,N/A,48",
                "10,25.5,",
            ],
            "time|temp|hum",
            &[
                "0 25.5 48",
                "1 25.5 48",
                "2 NaN 48",
                "3 NaN 48",
                "4 NaN 48",
                "5 NaN 48",
                "6 NaN 48",
                "7 NaN 48",
                "8 NaN 48",
                "9 NaN 48",
                "10 25.5 NaN",
            ],
            0,
        );
        sequence(
            d,
            &["time,temp,hum", "0,,48", "1,,49", "2,25,50"],
            "time|temp|hum",
            &["0 NaN 48", "1 NaN 49", "2 25 50"],
            0,
        );
    }
    let two = ["23 43", "23 43", "NaN 44", "NaN 45"];
    for bad in ["ERR", "--", "N/A", "error", "", "null", "断线", "---"] {
        for (a, sep) in [("=", " "), ("=", ","), (": ", ", ")] {
            let line = |t: &str, h: &str| format!("temp{a}{t}{sep}hum{a}{h}");
            let lines = [
                line("23", "43"),
                line("23", "43"),
                line(bad, "44"),
                line(bad, "45"),
            ];
            let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
            sequence("", &lines, "temp|hum", &two, 0);
        }
    }
    sequence(
        "",
        &[
            "temp 23 hum 43",
            "temp 23 hum 43",
            "temp ERR hum 44",
            "temp -- hum 45",
        ],
        "temp|hum",
        &two,
        0,
    );
    sequence(
        "",
        &[
            "x=5, y=2, z=1",
            "x=5, y=2, z=1",
            "x=5, y=2, z=",
            "x=, y=2, z=3",
        ],
        "x|y|z",
        &["5 2 1", "5 2 1", "5 2 NaN", "NaN 2 3"],
        0,
    );
    sequence(
        "",
        &[
            "acc: 1, 2, 3",
            "acc: 1, 2, 3",
            "acc: 1, --, 3",
            "acc: 1,,3",
            "acc: ERR",
        ],
        "acc[0]|acc[1]|acc[2]",
        &["1 2 3", "1 2 3", "1 NaN 3", "1 NaN 3", "NaN NaN NaN"],
        0,
    );
    sequence(
        "",
        &[
            "{\"t\":25}",
            "{\"t\":26}",
            "{\"t\":\"N/A\"}",
            "{\"t\":\"\"}",
        ],
        "t",
        &["25", "26", "NaN", "NaN"],
        0,
    );
    // 其余文本值不是缺测：保持上一个值；`error`、`open` 也可以是正经的名字
    sequence(
        "",
        &["v=1 mode=2", "v=1 mode=2", "v=1 mode=RUN", "v=1 mode=2"],
        "v|mode",
        &["1 2", "1 2", "1 2", "1 2"],
        0,
    );
    sequence(
        "",
        &["error: 0.5", "error: 0.6"],
        "error",
        &["0.5", "0.6"],
        0,
    );
    sequence(
        "",
        &["open=1 short=0", "open=0 short=1"],
        "open|short",
        &["1 0", "0 1"],
        0,
    );
}

/// 首个单位照原样；之后换了倍率才换算
#[test]
fn units_stay_as_printed() {
    sequence(
        "",
        &["V,I", "12.01V,123mA", "12.01V,0.124A"],
        "V<V>|I<mA>",
        &["12.01 123", "12.01 124"],
        0,
    );
    sequence(
        "",
        &["R1,C1", "4.7K,100nF", "4.7K,100nF"],
        "R1<K>|C1<nF>",
        &["4.7 100", "4.7 100"],
        0,
    );
    sequence(
        "",
        &[
            "b=900B", "b=900B", "b=1.5KiB", "b=1.5KB", "b=1.5MiB", "b=0.5GiB",
        ],
        "b<B>",
        &["900", "900", "1536", "1500", "1572864", "536870912"],
        0,
    );
    sequence(
        "",
        &["f=950Hz", "f=950Hz", "f=1.2k", "f=1.2kHz"],
        "f<Hz>",
        &["950", "950", "1200", "1200"],
        0,
    );
}

/// 计数不论递增、循环还是抖动都不能一个值一个通道，也不能让整段日志一直等确认
#[test]
fn counters_never_split_channels() {
    let forms = [
        "Loop #{} temp=20 hum=40",
        "第{}次 温度=20 湿度=40",
        "No.{} temp=20",
        "seq{}: temp=20",
        "Sample {}: 2.5",
        "T+{} temp=20",
        "{}ms: temp=20",
        "Burst {}: 2.5",
        "Burst #{} temp=20",
        "第{}次采样: 2.5",
        "adc {} -> 1.65 V",
        "#{} temp=20",
        "[{}] temp=20",
        "round {} | temp=20",
    ];
    for form in forms {
        for (start, period) in [(0, 10), (0, 1000), (1000, 1000), (2045, 7), (95, 20)] {
            let text: String = (0..150)
                .map(|k| form.replace("{}", &(start + k % period).to_string()) + "\n")
                .collect();
            let mut p = stream("");
            let rows = rows_of(&feed(p.as_mut(), text.as_bytes()));
            let n = p.channels().len();
            // 未收录的词 + 十以内反复出现的编号，和设备标号没有区别
            let ambiguous = form.starts_with("Burst {}") && period < 48;
            assert!(
                n <= 2 || ambiguous,
                "{form} {start} {period}: {:?}",
                names(p.as_ref())
            );
            assert!(
                rows.len() >= 100 || ambiguous,
                "{form} {start} {period}: {}",
                rows.len()
            );
        }
    }
    for form in [
        "Frame {}: 1,2,3",
        "frame#{} 1,2,3",
        "第{}帧：1,2,3",
        "Burst {}: 1,2,3",
        "#{}: 1,2,3",
    ] {
        for start in [1, 1000] {
            let text: String = (0..80)
                .map(|k| form.replace("{}", &(start + k).to_string()) + "\n")
                .collect();
            let mut p = package("", 0);
            let n = feed(p.as_mut(), text.as_bytes()).len();
            assert_eq!(
                (p.channels().len(), n, p.error_count()),
                (1, 80, 0),
                "{form}"
            );
        }
    }
}

/// 状态字成段出现或偶尔切换，都不能把一个信号拆开
#[test]
fn state_words_do_not_split_a_signal() {
    for (a, b) in [
        ("RUN", "STOP"),
        ("[RUN]", "[STOP]"),
        ("运行", "停止"),
        ("CAL", "FREE"),
    ] {
        let sep = if a.starts_with('[') { " " } else { "," };
        let text: String = (0..200)
            .map(|k| format!("{}{sep}{k},2.5\n", if k / 25 % 2 == 0 { a } else { b }))
            .collect();
        let mut p = stream("");
        feed(p.as_mut(), text.as_bytes());
        assert_eq!(p.channels().len(), 2, "{a} {:?}", names(p.as_ref()));
    }
}

/// ESP-IDF 二级引导的日志每次复位都来一遍：不添通道，也不插假样本
#[test]
fn esp_idf_boot_log_is_ignored() {
    const BOOT: &str = "\
I (29) boot: ESP-IDF v5.1.2 2nd stage bootloader
I (33) boot: chip revision: v3.0
I (41) boot.esp32: SPI Speed      : 40MHz
I (56) boot: Partition Table:
I (59) boot: ## Label            Usage          Type ST Offset   Length
I (67) boot:  0 nvs              WiFi data        01 02 00009000 00006000
I (74) boot:  1 phy_init         RF data          01 01 0000f000 00001000
I (81) boot:  2 factory          factory app      00 00 00010000 00100000
I (93) esp_image: segment 0: paddr=00010020 vaddr=3f400020 size=0b0a4h ( 45220) map
I (120) esp_image: segment 1: paddr=0001b0cc vaddr=3ffb0000 size=0263ch (  9788) load
I (194) cpu_start: cpu freq: 160000000 Hz
I (221) heap_init: At 3FFAE6E0 len 00001920 (6 KiB): DRAM
I (260) spi_flash: detected chip: generic
";
    let app = |n: usize| expand("I ({i}) app: temp=25.5 hum=53", n as u64);
    let mut p = stream("");
    let text = format!("{BOOT}{}{BOOT}{}{BOOT}{}", app(3), app(3), app(3));
    let rows = rows_of(&feed(p.as_mut(), text.as_bytes()));
    assert_eq!(names(p.as_ref()), ["temp", "hum"]);
    assert_eq!(rows, vec![vec![25.5, 53.0]; 9]);
    // 没有 ESP 前缀时，boot 是用户自己的名字
    sequence("", &["boot: 5", "boot: 6"], "boot", &["5", "6"], 0);
}

/// 表头后的分割线不冲掉列名，日期、时间两列都是时间戳，文字列不占通道
#[test]
fn headers_line_up_with_the_data() {
    for d in ["", ","] {
        let rows = ["1 25.3", "2 25.3", "3 25.3"];
        let row = |l: &str| ["1", "2", "3"].map(|n| l.replace("{n}", n));
        for (header, line, channels) in [
            (&["t,temp", "------- | -------"][..], "{n},25.3", "t|temp"),
            (&["t | temp", "---|---"], "{n} | 25.3", "t|temp"),
            (&["t | temp", "------|-----"], "{n} | 25.3", "t|temp"),
            (&["id,name,temp"], "{n},A,25.3", "id|temp"),
            (&["ID Temp State"], "{n} 25.3 OK", "ID|Temp"),
            (
                &["Date,Time,No,Temp"],
                "2024/05/12,12:34:56,{n},25.3",
                "No|Temp",
            ),
            (&["time,no,temp"], "12:34:56,{n},25.3", "no|temp"),
            (
                &["Timestamp,No,Temperature (°C)"],
                "2024-05-12 12:34:56,{n},25.3",
                "No|Temperature<°C>",
            ),
        ] {
            let data = row(line);
            let lines: Vec<&str> = header
                .iter()
                .copied()
                .chain(data.iter().map(|l| l.as_str()))
                .collect();
            sequence(d, &lines, channels, &rows, 0);
        }
    }
}
