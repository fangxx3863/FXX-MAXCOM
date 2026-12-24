//! 逐点模式：真实日志语料（设计阶段收集的 134 条，编号与来源一致）与语法组合测试。
//!
//! 语料写法：`frames` 每项是一帧，`名字=数值 单位` 用 ` | ` 隔开，名字为空 = 无名列。

mod plot_util;

use maxcom_core::plot::{ChannelInfo, PlotEvent};
use plot_util::*;

/// 整段日志怎么喂
#[derive(Clone, Copy, PartialEq)]
enum Feed {
    /// 连喂三遍，结果也应当是三遍：既验证两次确认后补回首个值，也验证通道不随重复变化
    Repeat,
    /// 只喂一遍：`SPI Speed : 40MHz` 这类与数据长得一样、但只打印一次的行
    Once,
}

struct Case {
    id: &'static str,
    lines: &'static [&'static str],
    frames: &'static [&'static str],
    feed: Feed,
}

const fn case(
    id: &'static str,
    lines: &'static [&'static str],
    frames: &'static [&'static str],
) -> Case {
    Case {
        id,
        lines,
        frames,
        feed: Feed::Repeat,
    }
}

const fn once(
    id: &'static str,
    lines: &'static [&'static str],
    frames: &'static [&'static str],
) -> Case {
    Case {
        id,
        lines,
        frames,
        feed: Feed::Once,
    }
}

/// 不得出图：连喂三遍也不行
const fn never(id: &'static str, lines: &'static [&'static str]) -> Case {
    case(id, lines, &[])
}

/// 电机 / PID / 电源语料
const MOTOR: &[Case] = &[
    case("m0", &["ch1: 25.3, kp2=0.5"], &["ch1=25.3 | kp2=0.5"]),
    case(
        "m1",
        &["encoder1=1024,encoder2=-1018"],
        &["encoder1=1024 | encoder2=-1018"],
    ),
    case(
        "m2",
        &["Kp=1.250 Ki=0.0400 Kd=0.0080"],
        &["Kp=1.25 | Ki=0.04 | Kd=0.008"],
    ),
    case(
        "m3",
        &["kp1=12.5;ki1=0.8;kd1=0.02;kp2=3.1;ki2=0.1;kd2=0"],
        &["kp1=12.5 | ki1=0.8 | kd1=0.02 | kp2=3.1 | ki2=0.1 | kd2=0"],
    ),
    case(
        "m4",
        &["target:1000,actual:985,err:15,out:3420"],
        &["target=1000 | actual=985 | err=15 | out=3420"],
    ),
    case("m5", &["1000:985:15"], &["=1000 | =985 | =15"]),
    case(
        "m6",
        &["target:actual:err", "1000:985:15", "1000:991:9"],
        &[
            "target=1000 | actual=985 | err=15",
            "target=1000 | actual=991 | err=9",
        ],
    ),
    case(
        "m7",
        &[
            "speed_ref\tspeed_fbk\tiq_ref\tiq_fbk",
            "1500\t1487.2\t2.35\t2.31",
        ],
        &["speed_ref=1500 | speed_fbk=1487.2 | iq_ref=2.35 | iq_fbk=2.31"],
    ),
    case(
        "m8",
        &["Ia,Ib,Ic,theta1,theta2", "0.52,-1.13,0.61,1.5708,3.1416"],
        &["Ia=0.52 | Ib=-1.13 | Ic=0.61 | theta1=1.5708 | theta2=3.1416"],
    ),
    case(
        "m9",
        &["Id=-0.12A Iq=3.45A Ud=-1.20V Uq=11.80V"],
        &["Id=-0.12 A | Iq=3.45 A | Ud=-1.2 V | Uq=11.8 V"],
    ),
    case(
        "m10",
        &["Id: -0.12 A, Iq: 3.45 A, Vbus: 24.10 V, Speed: 1500 rpm"],
        &["Id=-0.12 A | Iq=3.45 A | Vbus=24.1 V | Speed=1500 rpm"],
    ),
    case(
        "m11",
        &["Id -0.12 A Iq 3.45 A spd 1500 rpm"],
        &["Id=-0.12 A | Iq=3.45 A | spd=1500 rpm"],
    ),
    case(
        "m12",
        &["Iu=1.234,Iv=-0.617,Iw=-0.617,theta=2.0944"],
        &["Iu=1.234 | Iv=-0.617 | Iw=-0.617 | theta=2.0944"],
    ),
    case(
        "m13",
        &["Iu:350mA | Iv:-180mA | Iw:-170mA | Vbus:24.1V"],
        &["Iu=350 mA | Iv=-180 mA | Iw=-170 mA | Vbus=24.1 V"],
    ),
    // 一个名字带多个值：后面的裸数归它，带下标
    case(
        "m14",
        &["Iabc=1.02,-0.51,-0.51 Vdc=48.2"],
        &["Iabc[0]=1.02 | Iabc[1]=-0.51 | Iabc[2]=-0.51 | Vdc=48.2"],
    ),
    case(
        "m15",
        &["speed:1000,985,15"],
        &["speed[0]=1000 | speed[1]=985 | speed[2]=15"],
    ),
    case(
        "m16",
        &["Iabc=[1.02, -0.51, -0.51]"],
        &["Iabc[0]=1.02 | Iabc[1]=-0.51 | Iabc[2]=-0.51"],
    ),
    case(
        "m17",
        &["pos=(12.5,-3.2) yaw=90.0"],
        &["pos[0]=12.5 | pos[1]=-3.2 | yaw=90"],
    ),
    case(
        "m18",
        &["M1.speed=1200,M1.iq=2.31,M2.speed=-1198,M2.iq=-2.28"],
        &["M1.speed=1200 | M1.iq=2.31 | M2.speed=-1198 | M2.iq=-2.28"],
    ),
    case(
        "m19",
        &["M1: spd=1200 iq=2.31 | M2: spd=-1198 iq=-2.28"],
        &["M1.spd=1200 | M1.iq=2.31 | M2.spd=-1198 | M2.iq=-2.28"],
    ),
    case(
        "m20",
        &["adc_2=2048 adc_3=4095 vref=3.300V"],
        &["adc_2=2048 | adc_3=4095 | vref=3.3 V"],
    ),
    case(
        "m21",
        &["adc[0]=1023, adc[1]=877, adc[2]=12"],
        &["adc[0]=1023 | adc[1]=877 | adc[2]=12"],
    ),
    case(
        "m22",
        &["PT100=109.73ohm,T=25.1C"],
        &["PT100=109.73 ohm | T=25.1 C"],
    ),
    case(
        "m23",
        &["PT100: 109.73Ω  NTC1: 9.87kΩ  Rs: 0.35 Ω"],
        &["PT100=109.73 Ω | NTC1=9.87 kΩ | Rs=0.35 Ω"],
    ),
    case(
        "m24",
        &["R1=4.7K,R2=10K,R3=1M,R4=220R"],
        &["R1=4.7 K | R2=10 K | R3=1 M | R4=220 R"],
    ),
    case(
        "m25",
        &["R_shunt=950uohm, L=1.2mH, C=470uF, f=20kHz"],
        &["R_shunt=950 uohm | L=1.2 mH | C=470 uF | f=20 kHz"],
    ),
    case(
        "m26",
        &["duty=45.5% freq=16.0kHz Vbus=23.9V Ibus=1.85A temp=41.2°C"],
        &["duty=45.5 % | freq=16 kHz | Vbus=23.9 V | Ibus=1.85 A | temp=41.2 °C"],
    ),
    case(
        "m27",
        &["duty: 45 %, temp: 41.2 ℃"],
        &["duty=45 % | temp=41.2 ℃"],
    ),
    case(
        "m28",
        &["Speed(rpm):1500, Vbus(V):24.1, Torque(N.m):0.32"],
        &["Speed=1500 rpm | Vbus=24.1 V | Torque=0.32 N.m"],
    ),
    case(
        "m29",
        &["ax=0.12m/s^2 ay=-0.05m/s^2 az=9.81m/s^2 gz=1.75deg/s"],
        &["ax=0.12 m/s^2 | ay=-0.05 m/s^2 | az=9.81 m/s^2 | gz=1.75 deg/s"],
    ),
    case(
        "m30",
        &["pitch:-1.25 roll:0.33 yaw:178.90 gyro_y:-12.4 pwmL:-320 pwmR:-315"],
        &["pitch=-1.25 | roll=0.33 | yaw=178.9 | gyro_y=-12.4 | pwmL=-320 | pwmR=-315"],
    ),
    case(
        "m31",
        &["Pitch = -1.25 ; Gyro = -12.4 ; PWM = -320"],
        &["Pitch=-1.25 | Gyro=-12.4 | PWM=-320"],
    ),
    case(
        "m32",
        &["角度:-1.25,角速度:-12.4,输出:-320"],
        &["角度=-1.25 | 角速度=-12.4 | 输出=-320"],
    ),
    case(
        "m33",
        &["目标速度：1000，实际速度：985，误差：15"],
        &["目标速度=1000 | 实际速度=985 | 误差=15"],
    ),
    case(
        "m34",
        &["左轮编码器1=523 右轮编码器2=-518 舵机=1500us"],
        &["左轮编码器1=523 | 右轮编码器2=-518 | 舵机=1500 us"],
    ),
    case(
        "m35",
        &["电感1:1820 电感2:1755 电感3:320 偏差:-0.043"],
        &["电感1=1820 | 电感2=1755 | 电感3=320 | 偏差=-0.043"],
    ),
    case(
        "m36",
        &["输入电压:24.02V 输出电压:12.01V 输出电流:1.998A 效率:95.3%"],
        &["输入电压=24.02 V | 输出电压=12.01 V | 输出电流=1.998 A | 效率=95.3 %"],
    ),
    case(
        "m37",
        &["Kp1.25 Ki0.04 Kd0.008"],
        &["Kp=1.25 | Ki=0.04 | Kd=0.008"],
    ),
    case(
        "m38",
        &["spd1200,ang45.5,cur-1.8"],
        &["spd=1200 | ang=45.5 | cur=-1.8"],
    ),
    case(
        "m39",
        &["x1 0.12 x2 -0.34 u 1.50"],
        &["x1=0.12 | x2=-0.34 | u=1.5"],
    ),
    case(
        "m40",
        &["encoder1 1024 encoder2 -1018"],
        &["encoder1=1024 | encoder2=-1018"],
    ),
    case(
        "m41",
        &["1000 985.2 -15 0.0"],
        &["=1000 | =985.2 | =-15 | =0"],
    ),
    case(
        "m42",
        &["  1000   985.20\t  -15.00  "],
        &["=1000 | =985.2 | =-15"],
    ),
    case(
        "m43",
        &["err=1.5e-03,int=-2.5E+02,d=3e4"],
        &["err=0.0015 | int=-250 | d=30000"],
    ),
    case(
        "m44",
        &["Kp=.5,Ki=-.05,Kd=1."],
        &["Kp=0.5 | Ki=-0.05 | Kd=1"],
    ),
    case("m45", &["err=+12.5 out=+0.80"], &["err=12.5 | out=0.8"]),
    case(
        "m46",
        &[
            "Iq=nan,speed=1200,theta=inf",
            "Iq=-nan,speed=1201,theta=-inf",
        ],
        &[
            "Iq=nan | speed=1200 | theta=inf",
            "Iq=nan | speed=1201 | theta=-inf",
        ],
    ),
    case(
        "m47",
        &["status=0x1F,fault=0x0000,speed=1200"],
        &["status=31 | fault=0 | speed=1200"],
    ),
    case("m48", &["enc:0xFFFE cnt:0X0010"], &["enc=65534 | cnt=16"]),
    case(
        "m49",
        &["state=RUN mode=2 spd=1200 dir=CW Iq=2.31"],
        &["mode=2 | spd=1200 | Iq=2.31"],
    ),
    case(
        "m50",
        &["[PID] target=1000 actual=985 out=3420"],
        &["target=1000 | actual=985 | out=3420"],
    ),
    case(
        "m51",
        &["[12:34:56.789] Id=0.12 Iq=3.45"],
        &["Id=0.12 | Iq=3.45"],
    ),
    case(
        "m52",
        &["[1023456] spd=1200 iq=2.31"],
        &["spd=1200 | iq=2.31"],
    ),
    case(
        "m53",
        &["\u{1b}[0;32mI (12345) FOC: Id=0.12 Iq=3.45\u{1b}[0m"],
        &["Id=0.12 | Iq=3.45"],
    ),
    case(
        "m54",
        &["t=1234ms, sp=100.0, pv=98.7, op=45.2%"],
        &["t=1234 ms | sp=100 | pv=98.7 | op=45.2 %"],
    ),
    case(
        "m55",
        &[r#"{"target":1000,"actual":985.5,"kp1":1.2}"#],
        &["target=1000 | actual=985.5 | kp1=1.2"],
    ),
    case("m56", &["$1000,985,15;"], &["=1000 | =985 | =15"]),
    case(
        "m57",
        &["Kp=1.2,Ki=0.05,Kd=0.01,"],
        &["Kp=1.2 | Ki=0.05 | Kd=0.01"],
    ),
    never("m58", &["Kp=,Ki=,Kd="]),
    case(
        "m59",
        &["Motor Speed: 1500 rpm, Bus Voltage: 24.1 V"],
        &["Motor Speed=1500 rpm | Bus Voltage=24.1 V"],
    ),
    case(
        "m60",
        &["speed: 985/1000 rpm, iq: 2.31/2.50 A"],
        &["speed[0]=985 rpm | speed[1]=1000 rpm | iq[0]=2.31 A | iq[1]=2.5 A"],
    ),
    case(
        "m61",
        &["Ibus=950mA", "Ibus=1.02A"],
        &["Ibus=950 mA", "Ibus=1020 mA"],
    ),
    // m62（运行中回显一次参数）见 parameter_echo_joins_on_second_sighting
    never("m63", &["FOC driver v2.1.3 init OK, 170MHz"]),
    never("m64", &["OVERCURRENT FAULT!"]),
];

/// 通用固件语料（ESP-IDF / Zephyr / RT-Thread / Arduino / Teleplot / VOFA+ / JSON…）
const GENERAL: &[Case] = &[
    case("g0", &["ch1: 25.3, kp2=0.5"], &["ch1=25.3 | kp2=0.5"]),
    case(
        "g1",
        &["ch1=1.0,ch2=2.0,ch3=3.0"],
        &["ch1=1 | ch2=2 | ch3=3"],
    ),
    case(
        "g2",
        &["I (1234) SENSOR: temp=25.31, hum=48.2"],
        &["temp=25.31 | hum=48.2"],
    ),
    case(
        "g3",
        &["I (152340) PID: set:100.0 fb:98.7 out:0.42"],
        &["set=100 | fb=98.7 | out=0.42"],
    ),
    case(
        "g4",
        &["\u{1b}[0;32mI (8231) adc1: raw=2048 mv=1650\u{1b}[0m"],
        &["raw=2048 | mv=1650"],
    ),
    case(
        "g5",
        &["W (5120) motor2: iq=1.52A id=-0.03A rpm=1500"],
        &["iq=1.52 A | id=-0.03 A | rpm=1500"],
    ),
    once(
        "g6",
        &[
            "I (31) boot: ESP-IDF v5.1.2 2nd stage bootloader",
            "I (31) boot: compile time Dec 12 2023 10:22:31",
            "I (44) boot.esp32: SPI Speed      : 40MHz",
            "I (320) heap_init: At 3FFAE6E0 len 00001920 (6 KiB): DRAM",
        ],
        &[],
    ),
    once(
        "g7",
        &["I (1520) wifi:new:<6,0>, old:<1,0>, ap:<255,255>, sta:<6,0>, prof:1"],
        &[],
    ),
    never(
        "g8",
        &["I (2210) esp_netif_handlers: sta ip: 192.168.1.37, mask: 255.255.255.0, gw: 192.168.1.1"],
    ),
    case(
        "g9",
        &["[00:00:01.234,567] <inf> sensor: temp=25.31 hum=48.2"],
        &["temp=25.31 | hum=48.2"],
    ),
    case(
        "g10",
        &["temp: 27.950000; press: 100.571289; humidity: 61.014648"],
        &["temp=27.95 | press=100.571289 | humidity=61.014648"],
    ),
    never(
        "g11",
        &["*** Booting Zephyr OS build v3.6.0-1234-gabcdef ***"],
    ),
    case(
        "g12",
        &["[D/sensor] temp:25.6 C, humi:48.9 %"],
        &["temp=25.6 C | humi=48.9 %"],
    ),
    case(
        "g13",
        &["[1234] I/motor.ctrl: speed:1500 rpm, cur:0.85 A"],
        &["speed=1500 rpm | cur=0.85 A"],
    ),
    never(
        "g14",
        &[
            " \\ | /",
            "- RT -     Thread Operating System",
            " / | \\     4.1.1 build Dec 12 2023 10:22:31",
            " 2006 - 2022 Copyright by RT-Thread team",
            "msh >",
        ],
    ),
    never(
        "g15",
        &[
            "tshell   20  running 0x000000cc 0x00001000    11%   0x0000000a 000",
            "tidle0   31  ready   0x00000058 0x00000200    25%   0x0000000b 000",
        ],
    ),
    never(
        "g16",
        &[
            "IDLE            R       0       118     2",
            "MotorTask       B       5       210     3",
        ],
    ),
    case(
        "g17",
        &["temp:25.3,hum:48.2,setpoint:26"],
        &["temp=25.3 | hum=48.2 | setpoint=26"],
    ),
    case(
        "g18",
        &["Min:0\tMax:1023\tSensor_1:512"],
        &["Min=0 | Max=1023 | Sensor_1=512"],
    ),
    case("g19", &["512\t498\t1023"], &["=512 | =498 | =1023"]),
    case("g20", &["12.5 13.1 -0.7"], &["=12.5 | =13.1 | =-0.7"]),
    case(
        "g21",
        &["  1.00   -20.50    3.25"],
        &["=1 | =-20.5 | =3.25"],
    ),
    case("g22", &["1023"], &["=1023"]),
    case("g23", &[">temp:25.3"], &["temp=25.3"]),
    case(
        "g24",
        &[">temp:1627551892437:25.3§°C"],
        &["temp=25.3 °C"],
    ),
    case(
        "g25",
        &[">rpm:1627551892444:1500;1627551892454:1510;1627551892464:1522§rpm|g"],
        &["rpm=1500 rpm", "rpm=1510 rpm", "rpm=1522 rpm"],
    ),
    never("g26", &[">state:Running|t"]),
    case(
        "g27",
        &["samples:1.0,2.0,3.0"],
        &["samples[0]=1 | samples[1]=2 | samples[2]=3"],
    ),
    case("g28", &["1.0,2.0,3.0"], &["=1 | =2 | =3"]),
    case(
        "g29",
        &["d:0.12,-0.50,3.30,"],
        &["d[0]=0.12 | d[1]=-0.5 | d[2]=3.3"],
    ),
    case(
        "g30",
        &["CH1,CH2,CH3", "1.10,2.20,3.30", "1.11,2.21,3.31"],
        &["CH1=1.1 | CH2=2.2 | CH3=3.3", "CH1=1.11 | CH2=2.21 | CH3=3.31"],
    ),
    // 时间列是普通通道，由用户选作 X 轴
    case(
        "g31",
        &["time_ms,setpoint,speed,pwm", "0,1000,0,50", "10,1000,120,48"],
        &[
            "time_ms=0 | setpoint=1000 | speed=0 | pwm=50",
            "time_ms=10 | setpoint=1000 | speed=120 | pwm=48",
        ],
    ),
    case(
        "g32",
        &["Time(s),Vbus[V],Ibus[A]", "0.01,24.1,1.52"],
        &["Time=0.01 s | Vbus=24.1 V | Ibus=1.52 A"],
    ),
    case(
        "g33",
        &[r#"{"temp":25.3,"hum":48.2,"id":"node1"}"#],
        &["temp=25.3 | hum=48.2"],
    ),
    // ts 与 g31 的时间列一样当普通通道
    case(
        "g34",
        &[r#"{"ts":123456,"imu":{"ax":0.01,"ay":-0.02},"adc":[100,200]}"#],
        &["ts=123456 | imu.ax=0.01 | imu.ay=-0.02 | adc[0]=100 | adc[1]=200"],
    ),
    case(
        "g35",
        &["ax:0.01 ay:-0.02 az:9.81 gx:1.2 gy:-0.3 gz:0.0"],
        &["ax=0.01 | ay=-0.02 | az=9.81 | gx=1.2 | gy=-0.3 | gz=0"],
    ),
    case(
        "g36",
        &["ax = -0.12, ay =  0.03 ,az= 9.79"],
        &["ax=-0.12 | ay=0.03 | az=9.79"],
    ),
    case(
        "g37",
        &["acc=[0.1, 0.2, 9.8] gyro=[1, -2, 3]"],
        &["acc[0]=0.1 | acc[1]=0.2 | acc[2]=9.8 | gyro[0]=1 | gyro[1]=-2 | gyro[2]=3"],
    ),
    case(
        "g38",
        &["pos: (1.0, 2.5, -3.2)"],
        &["pos[0]=1 | pos[1]=2.5 | pos[2]=-3.2"],
    ),
    case("g39", &["(1,2,3)"], &["=1 | =2 | =3"]),
    case(
        "g40",
        &["Accel X: 0.12, Y: -0.05, Z: 9.81 m/s^2"],
        &["Accel X=0.12 | Y=-0.05 | Z=9.81 m/s^2"],
    ),
    case(
        "g41",
        &["[12:34:56.789] temp=25.3 hum=48"],
        &["temp=25.3 | hum=48"],
    ),
    case(
        "g42",
        &["2024-05-12 12:34:56.789 INFO speed: 1500, target: 1600"],
        &["speed=1500 | target=1600"],
    ),
    case(
        "g43",
        &["[12:34:56.789] 1.0,2.0,3.0"],
        &["=1 | =2 | =3"],
    ),
    never(
        "g44",
        &["RTC: 2024-05-12 12:34:56", "Build: Dec 12 2023 10:22:31"],
    ),
    never("g45", &["FW: v1.2.3", "version=1.0.4", "HW rev 2.1"]),
    never(
        "g46",
        &["MAC: 24:6F:28:AE:12:34", "BSSID=00-11-22-33-44-55"],
    ),
    never("g47", &["Connected to 192.168.1.10:8080, retry 3"]),
    never(
        "g48",
        &[
            "System init OK",
            "Loop 12 done in 35 ms",
            "Received 128 bytes from 0x20001000",
            "Hello World 1",
        ],
    ),
    case("g49", &["PT100: 23.45 C"], &["PT100=23.45 C"]),
    case(
        "g50",
        &["PT100=109.73Ω T=25.02°C"],
        &["PT100=109.73 Ω | T=25.02 °C"],
    ),
    case(
        "g51",
        &["PT100_1 = 23.45, PT100_2 = 24.01"],
        &["PT100_1=23.45 | PT100_2=24.01"],
    ),
    // 一组数据分四行打印：攒成一帧
    case(
        "g52",
        &[
            "RTD value: 8231",
            "Ratio = 0.25119019",
            "Resistance = 108.01",
            "Temperature = 20.62",
        ],
        &["RTD value=8231 | Ratio=0.25119019 | Resistance=108.01 | Temperature=20.62"],
    ),
    case(
        "g53",
        &["R=980Ω", "R=1.02kΩ", "R=1.1 kohm"],
        &["R=980 Ω", "R=1020 Ω", "R=1100 Ω"],
    ),
    // 原期望把裸 K 展开成 4700；与 m24 冲突，按「数值保持打印原样」的决定取 4.7 K
    case(
        "g54",
        &["R1=4.7K, R2=10K, C1=100nF"],
        &["R1=4.7 K | R2=10 K | C1=100 nF"],
    ),
    case(
        "g55",
        &["Vbus=24.1V Ibus=350mA P=8.4W eff=92.5% f=20kHz"],
        &["Vbus=24.1 V | Ibus=350 mA | P=8.4 W | eff=92.5 % | f=20 kHz"],
    ),
    case(
        "g56",
        &["speed (rpm) = 1500 | angle [deg] = 87.5"],
        &["speed=1500 rpm | angle=87.5 deg"],
    ),
    case(
        "g57",
        &["Kp=1.2e-3 Ki=5E-05 Kd=.5 err=+0.25"],
        &["Kp=0.0012 | Ki=0.00005 | Kd=0.5 | err=0.25"],
    ),
    case(
        "g58",
        &["温度：25.3℃，湿度：48.2%"],
        &["温度=25.3 ℃ | 湿度=48.2 %"],
    ),
    case(
        "g59",
        &["temp=nan hum=48.2", "temp=25.3 hum=48.3"],
        &["temp=nan | hum=48.2", "temp=25.3 | hum=48.3"],
    ),
    case("g60", &["adc=0x0FFF"], &["adc=4095"]),
    never("g61", &["00 11 22 33 44 55 66 77 88 99"]),
    never(
        "g62",
        &["$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47"],
    ),
    case(
        "g63",
        &[
            "temp: 25.1",
            "I (900) wifi: connected, channel 6",
            "temp: 25.2",
            "ADC calibration done, 3 retries",
            "temp: 25.3",
        ],
        &["temp=25.1", "temp=25.2", "temp=25.3"],
    ),
    case(
        "g64",
        &["temp:25.1", "rpm:1500", "temp:25.2", "rpm:1510"],
        &["temp=25.1 | rpm=1500", "temp=25.2 | rpm=1510"],
    ),
    // 原期望的名字是 ax…、v，并注明可带组名；这里带上，两台设备打印同名字段时才不会混
    case(
        "g65",
        &[
            "imu ax:0.1 ay:0.2 az:9.8",
            "bat v:3.92",
            "imu ax:0.1 ay:0.3 az:9.8",
            "bat v:3.91",
        ],
        &[
            "imu.ax=0.1 | imu.ay=0.2 | imu.az=9.8 | bat v=3.92",
            "imu.ax=0.1 | imu.ay=0.3 | imu.az=9.8 | bat v=3.91",
        ],
    ),
    case(
        "g66",
        &["1.0,2.0,3.0", "1.1,2.", "1.2,2.2,3.2"],
        &["=1 | =2 | =3", "=1.2 | =2.2 | =3.2"],
    ),
    case("g67", &["battery 3.92V (78%)"], &["battery[0]=3.92 V | battery[1]=78 %"]),
    // g68（1024 个元素的数组行）由程序生成，见 wide_array_line_points_to_package_mode
];

/// 一帧期望 → 通道与数值
fn parse_frame(frame: &str) -> (Vec<ChannelInfo>, Vec<f64>) {
    frame
        .split(" | ")
        .map(|f| {
            let (name, rest) = f.rsplit_once('=').expect("名字=数值");
            let (value, unit) = rest.split_once(' ').unwrap_or((rest, ""));
            (info(name, unit), value.parse::<f64>().expect("数值"))
        })
        .unzip()
}

fn check(case: &Case, delimiter: &str, encode: impl Fn(&str) -> Vec<u8>) {
    let ctx = format!("{} 分隔符 {delimiter:?} {:?}", case.id, case.lines);
    let mut p = stream(delimiter);
    let rounds = if case.feed == Feed::Once { 1 } else { 3 };
    let mut events = Vec::new();
    for _ in 0..rounds {
        for l in case.lines {
            let mut bytes = encode(l);
            bytes.extend_from_slice(b"\r\n");
            p.feed_events(&bytes, &mut |e| events.push(e));
        }
    }
    let rows = rows_of(&events);
    if case.frames.is_empty() {
        assert!(rows.is_empty(), "不该出图：{ctx}\n得到 {rows:?}");
        return;
    }
    let want: Vec<_> = case.frames.iter().map(|f| parse_frame(f)).collect();
    assert_eq!(p.channels(), want[0].0, "通道：{ctx}");
    let want: Vec<Vec<f64>> = (0..rounds)
        .flat_map(|_| want.iter().map(|(_, v)| v.clone()))
        .collect();
    assert!(
        same_rows(&rows, &want),
        "数值：{ctx}\n得到 {rows:?}\n期望 {want:?}"
    );
    assert_eq!(rows.len(), want.len(), "帧数：{ctx}");
}

fn corpus() -> impl Iterator<Item = &'static Case> {
    MOTOR.iter().chain(GENERAL)
}

#[test]
fn corpus_auto_and_every_explicit_delimiter() {
    assert_eq!(corpus().count() + 2, 134, "语料不得缺漏（m62、g68 单列）");
    for c in corpus() {
        for d in ["", "auto", ",", ";", "|", " ", "\t"] {
            check(c, d, |l| l.as_bytes().to_vec());
        }
    }
}

#[test]
fn corpus_in_gbk() {
    let mut encoded = 0;
    for c in corpus() {
        // Ω、℃、§、° 都在 GBK 里；整行 ASCII 的用例重放没有意义
        let fits = c
            .lines
            .iter()
            .all(|l| !encoding_rs::GBK.encode(l).2 && !l.is_ascii());
        if fits {
            encoded += 1;
            check(c, "", |l| encoding_rs::GBK.encode(l).0.into_owned());
        }
    }
    assert_eq!(encoded, 12, "含非 ASCII 的用例应全部能以 GBK 重放");
}

#[test]
fn corpus_is_chunking_invariant() {
    for c in corpus() {
        let mut bytes = Vec::new();
        for _ in 0..2 {
            for l in c.lines {
                bytes.extend_from_slice(l.as_bytes());
                bytes.push(b'\n');
            }
        }
        assert_chunking_invariant(c.id, || stream(""), &bytes);
    }
}

/// m62：运行中回显一次参数。语料原期望 Kp/Ki/Kd 当场成为通道；按「新名字见两次才登记」，
/// 只打印一次的不占通道，反复打印的从第二次起接在末尾，原有通道不受影响。
#[test]
fn parameter_echo_joins_on_second_sighting() {
    let first = "spd=1200 iq=2.31\nKp=1.2 Ki=0.05 Kd=0.01\nspd=1210 iq=2.35\n";
    let mut p = stream("");
    // 第二轮可能还没打完，自动模式要到第三个 spd 才敢认定 Kp 那行只是插话
    assert!(feed(p.as_mut(), first.as_bytes()).is_empty());
    assert_eq!(reason(p.as_ref()).as_deref(), Some("pending_confirm"));
    let rows = rows_of(&feed(p.as_mut(), b"spd=1220 iq=2.40\n"));
    assert_eq!(
        rows,
        vec![vec![1200.0, 2.31], vec![1210.0, 2.35], vec![1220.0, 2.4]]
    );
    // 手选了标点分隔符就不必等
    let mut e = stream(",");
    let commas = first.replace(' ', ",");
    let rows = rows_of(&feed(e.as_mut(), commas.as_bytes()));
    assert_eq!(rows, vec![vec![1200.0, 2.31], vec![1210.0, 2.35]]);

    for mut p in [p, e] {
        assert_eq!(names(p.as_ref()), ["spd", "iq"]);
        feed(p.as_mut(), b"Kp=1.3 Ki=0.06 Kd=0.02\n");
        // 新通道可能每轮都来，先等它几帧；等不到就按原节奏走，期间一帧不少
        let mut rows = Vec::new();
        for i in 0..10 {
            let line = format!("spd={i} iq=2.41\n");
            rows.extend(rows_of(&feed(p.as_mut(), line.as_bytes())));
        }
        let want: Vec<_> = (0..10)
            .map(|i| vec![f64::from(i), 2.41, 1.3, 0.06, 0.02])
            .collect();
        assert_eq!(rows, want);
        assert_eq!(names(p.as_ref()), ["spd", "iq", "Kp", "Ki", "Kd"]);
    }
}

/// g68：上千个值的一行在逐点模式不建通道，并提示改用分包
#[test]
fn wide_array_line_points_to_package_mode() {
    let line = format!("adc=[{}]\n", join((0..1024).map(|i| 2048 + i % 7), ","));
    for d in ["", ","] {
        let mut p = stream(d);
        let events = feed(p.as_mut(), line.repeat(3).as_bytes());
        assert!(events.is_empty());
        assert!(p.channels().is_empty());
        assert_eq!(p.error_count(), 3);
        assert_eq!(reason(p.as_ref()).as_deref(), Some("too_many_values"));
    }
    let mut p = package("", 0);
    let events = feed(p.as_mut(), line.as_bytes());
    assert_eq!(p.channels(), vec![info("adc", "")]);
    assert!(matches!(&events[..], [PlotEvent::Package { channel: 0, data }] if data.len() == 1024));
}

// ── 组合生成 ──

const NAMES: &[&str] = &[
    "Kp",
    "kp1",
    "adc_2",
    "M1.speed",
    "PT100",
    "x2",
    "目标速度",
    "adc[0]",
    "3V3",
    "Accel X",
    "err",
    "电感1",
];
const KEY_VALUE: &[&str] = &["=", " = ", ":", ": ", "：", " : ", ":=", " -> ", " ", "\t"];
const FIELD_SEP: &[&str] = &[",", ", ", ";", " ; ", "|", " | ", "，", " ", "  ", "\t"];
const NUMBERS: &[(&str, f64)] = &[
    ("0", 0.0),
    ("-15", -15.0),
    ("+0.80", 0.8),
    (".5", 0.5),
    ("1.", 1.0),
    ("1.5e-03", 0.0015),
    ("2E5", 200000.0),
    ("0x1F", 31.0),
    ("nan", f64::NAN),
    ("inf", f64::INFINITY),
    ("1234567", 1234567.0),
];
/// 单位与它和数值之间的空白
const UNITS: &[(&str, &str)] = &[
    ("", ""),
    ("", "V"),
    ("", "mA"),
    (" ", "rpm"),
    ("", "%"),
    ("", "°C"),
    (" ", "kΩ"),
    ("", "m/s^2"),
    (" ", "ohm"),
];
const PREFIXES: &[(&str, &str)] = &[
    ("[12:34:56.789] ", ""),
    ("12:30:45.123 -> ", ""),
    ("2024-05-12 12:34:56 INFO ", ""),
    ("I (1234) TAG: ", ""),
    ("\u{1b}[0;32mI (1234) TAG: ", "\u{1b}[0m"),
    ("[00:00:01.234,567] <inf> main: ", ""),
    ("[D/PID] ", ""),
    ("[1234] I/motor.ctrl: ", ""),
    ("[1023456] ", ""),
    ("$", ";"),
];

/// 有歧义、因而不参与组合的写法；每条都说明为什么写不清楚
fn excluded(
    name: &str,
    kv: &str,
    sep: &str,
    number: &str,
    unit: (&str, &str),
) -> Option<&'static str> {
    let soft_kv = kv.trim().is_empty();
    let soft_sep = sep.trim().is_empty();
    let glued_unit = !unit.1.is_empty() && unit.0.is_empty();
    if name.contains(' ') && soft_sep {
        return Some("名字带空格又用空白分隔字段：分不清空格属于谁");
    }
    if name.starts_with(|c: char| c.is_ascii_digit()) && soft_kv {
        return Some("`3V3 5`：没有 = 或 : 时数字开头的词看不出是名字");
    }
    if name.starts_with(|c: char| c.is_ascii_digit()) && kv.contains("->") {
        return Some("`3V -> 5V`：也可能是「从 3V 变到 5V」");
    }
    if glued_unit && matches!(number, "nan" | "inf") {
        return Some("`nanV` 是一个单词");
    }
    None
}

/// 名字、（数值文本, 期望值）、（空白, 单位）
type FieldText = (
    &'static str,
    (&'static str, f64),
    (&'static str, &'static str),
);

/// 三个字段一行，名字 / 数值 / 单位各自错位取用
fn fields_at(n: usize, v: usize, u: usize) -> [FieldText; 3] {
    [0, 1, 2].map(|i| {
        (
            NAMES[(n + i * 5) % NAMES.len()],
            NUMBERS[(v + i * 4) % NUMBERS.len()],
            UNITS[(u + i * 2) % UNITS.len()],
        )
    })
}

fn check_combo(prefix: (&str, &str), kv: &str, sep: &str, n: usize, v: usize, u: usize) -> usize {
    let fields = fields_at(n, v, u);
    if fields
        .iter()
        .any(|(name, num, unit)| excluded(name, kv, sep, num.0, *unit).is_some())
    {
        return 0;
    }
    let body: Vec<String> = fields
        .iter()
        .map(|(name, num, unit)| format!("{name}{kv}{}{}{}", num.0, unit.0, unit.1))
        .collect();
    let line = format!("{}{}{}\n", prefix.0, body.join(sep), prefix.1);
    let want_channels: Vec<ChannelInfo> = fields.iter().map(|f| info(f.0, f.2 .1)).collect();
    let want: Vec<f64> = fields.iter().map(|f| f.1 .1).collect();
    let explicit = match sep.trim() {
        "" if sep.contains('\t') => "\t",
        "" => " ",
        "，" => ",",
        s => s,
    };
    for d in ["", explicit] {
        let mut p = stream(d);
        let events = feed(p.as_mut(), line.repeat(2).as_bytes());
        assert_eq!(p.channels(), want_channels, "分隔符 {d:?} 行 {line:?}");
        assert!(
            same_rows(&rows_of(&events), &[want.clone(), want.clone()]),
            "分隔符 {d:?} 行 {line:?}\n得到 {events:?}"
        );
    }
    1
}

#[test]
fn generated_combinations() {
    let mut checked = 0;
    for kv in KEY_VALUE {
        for sep in FIELD_SEP {
            for n in 0..NAMES.len() {
                for v in 0..NUMBERS.len() {
                    // 单位与数值错开取，几轮之内两两都会遇到
                    for u in [v % UNITS.len(), (v + n + 4) % UNITS.len()] {
                        checked += check_combo(("", ""), kv, sep, n, v, u);
                    }
                }
            }
        }
    }
    assert!(checked > 12_000, "排除规则吃掉了太多组合：只剩 {checked}");
}

#[test]
fn generated_combinations_behind_log_prefixes() {
    let mut checked = 0;
    for prefix in PREFIXES {
        for (k, kv) in KEY_VALUE.iter().enumerate() {
            for (s, sep) in FIELD_SEP.iter().enumerate() {
                for n in 0..NAMES.len() {
                    checked += check_combo(*prefix, kv, sep, n, k + s + n, s + n);
                }
            }
        }
    }
    assert!(checked > 5_000, "只剩 {checked}");
}

/// 纯数值行：分隔符 × 列数 × 括号
#[test]
fn generated_bare_rows() {
    let numbers: Vec<&(&str, f64)> = NUMBERS.iter().collect();
    for sep in FIELD_SEP {
        for width in 2..=8 {
            for (open, close) in [("", ""), ("[", "]"), ("(", ")"), ("{", "}"), ("", sep)] {
                for v in 0..numbers.len() {
                    let cells: Vec<_> = (0..width)
                        .map(|i| numbers[(v + i) % numbers.len()])
                        .collect();
                    let text = cells.iter().map(|c| c.0).collect::<Vec<_>>().join(sep);
                    let line = format!("{open}{text}{close}\n");
                    let want: Vec<f64> = cells.iter().map(|c| c.1).collect();
                    for d in ["", ","] {
                        let mut p = stream(d);
                        let rows = rows_of(&feed(p.as_mut(), line.as_bytes()));
                        assert!(
                            same_rows(&rows, std::slice::from_ref(&want)),
                            "{d:?} {line:?} {rows:?}"
                        );
                        assert_eq!(p.channels(), vec![info("", ""); width], "{line:?}");
                    }
                }
            }
        }
    }
}

/// 同一条 printf 只有数值在变，通道就不许变
#[test]
fn only_values_change_channels_do_not() {
    const TEMPLATES: &[&str] = &[
        "target={} actual={} out={}",
        "Min:{}\tMax:{}\tS_1:{}",
        "{}:{}:{}",
        "{} {} {}",
        "{},{},{}",
        "speed {} cur {}",
        "speed {} cur={}",
        "ADC {} {} {}",
        "ADC: {} {}",
        "speed,{},cur,{}",
        "acc: {}, {}, {}",
        "ch 1: {}, ch 2: {}",
        "ch 1 {} ch 2 {}",
        "Motor 1 speed={} cur={}",
        "Motor 1: speed={}, cur={}",
        "[M1] speed={} cur={}",
        "M1: spd={} iq={} | M2: spd={} iq={}",
        "imu ax:{} ay:{}",
        "Bus Voltage: {} V, Speed: {} rpm",
        "Id {} A Iq {} A",
        "T{},H{}",
        "speed: {}/{} rpm",
        "pos=({},{}) yaw={}",
        "state=RUN speed={} dir=CW cur={}",
        "state:RUN speed:{}",
        "battery {}V (charging)",
        "RUN,{},{}",
        "I (1234) PID: set:{} fb:{}",
        "{\"a\":{},\"b\":[{},{}]}",
        ">rpm:{}",
        "1: {}, 2: {}",
        "err={} int={}",
        "$ADC,{},{}*47",
    ];
    const VALUES: &[&str] = &["0", "5", "12", "100", "1000", "123456", "2.5", "0.004"];
    for t in TEMPLATES {
        let slots = t.matches("{}").count();
        let mut channels = None;
        for d in ["", ","] {
            let mut p = stream(d);
            for (round, _) in VALUES.iter().enumerate().chain(VALUES.iter().enumerate()) {
                let mut line = t.to_string();
                for s in 0..slots {
                    line = line.replacen("{}", VALUES[(round + s * 3) % VALUES.len()], 1);
                }
                line.push('\n');
                let rows = rows_of(&feed(p.as_mut(), line.as_bytes()));
                assert!(rows.iter().all(|r| r.len() == p.channels().len()));
            }
            let got = p.channels();
            assert!(!got.is_empty(), "{t} 没有出图");
            assert_eq!(
                *channels.get_or_insert(got.clone()),
                got,
                "{t} 分隔符 {d:?}"
            );
            assert!(got.len() <= slots, "{t} 的通道数随数值膨胀：{got:?}");
        }
    }
}

/// 计数前缀每行都变：不能变成名字，也不能让真正的通道一行一换
#[test]
fn counters_never_become_names() {
    for (t, want) in [
        ("[{}] speed=1.5", "speed"),
        ("({}) speed=1.5", "speed"),
        ("{}: speed=1.5", "speed"),
        ("{} speed=1.5", "speed"),
        ("iter {}: speed=1.5", "speed"),
        ("Sample {}: speed=1.5", "speed"),
        ("I ({}) PID: speed=1.5", "speed"),
        (">speed:{}:1.5", "speed"),
    ] {
        let mut p = stream("");
        let mut frames = 0;
        for i in 0..300 {
            let line = t.replace("{}", &i.to_string()) + "\n";
            frames += feed(p.as_mut(), line.as_bytes()).len();
        }
        assert_eq!(p.channels(), vec![info(want, "")], "{t}");
        assert_eq!(frames, 300, "{t}");
    }
}
