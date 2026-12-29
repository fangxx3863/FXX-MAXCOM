import type { ToolDef } from "./common";
import {
  build555, buildCurrentDivider, buildVoltageDivider, buildLedResistor, buildOhm, buildFilter,
  buildTimeConstant, buildThreePhase, buildReactance,
} from "./circuit";
import {
  buildBatteryLife, buildCapacitorDischarge, buildParallelSeriesCapacitor, buildSmdResistor,
  buildSmdCapacitor, buildColorCode, buildThermistor, buildParallelSeriesResistor,
} from "./components";
import {
  buildDbmWatt, buildFrequencyWavelength, buildTraceImpedance, buildPcbTraceWidth, buildAttenuator,
  buildDbLinear, buildBandwidth,
} from "./rf-pcb";
import {
  buildUnitConverter, buildCapacitanceConversion, buildNumberBase, buildWireGauge, buildFraction,
  UNITS,
} from "./units";
import { buildAudioDb } from "./audio";
import { buildChecksum } from "./checksum";

// ── 工具目录 ──
export const TOOLS: ToolDef[] = [
  { id: "555", icon: "ic-555", title: "555 定时器计算器", desc: "根据 R1 和 C1 计算单稳态输出脉冲宽度", build: build555 },
  { id: "attenuator", icon: "attenuator", title: "衰减器计算器", desc: "Pi / 桥T / 反射式 / T 型衰减器电阻计算", build: buildAttenuator },
  { id: "battery-life", icon: "battery", title: "电池续航时间计算器", desc: "根据电池容量和负载电流估算续航时间", build: buildBatteryLife },
  { id: "capacitance-conversion", icon: "capacitor", title: "电容换算", desc: "pF/nF/µF/F 换算及三位电容代码解读", build: buildCapacitanceConversion },
  { id: "capacitor-safe-discharge", icon: "capacitor-discharge", title: "电容器安全放电计算器", desc: "计算放电时间、初始功率、时间常数和能量", build: buildCapacitorDischarge },
  { id: "current-divider", icon: "current-divider", title: "分流器计算器", desc: "计算多路并联电阻上的分流电流", build: buildCurrentDivider },
  { id: "voltage-divider", icon: "voltage-divider", title: "分压器计算器", desc: "根据输入电压和 R1/R2 计算输出电压", build: buildVoltageDivider },
  { id: "dbm-watt", icon: "antenna", title: "dBm 和瓦特转换", desc: "dBm 与 mW/W 之间互转", build: buildDbmWatt },
  { id: "db-linear", icon: "log-linear", title: "dB 与线性转换", desc: "电压(20log)/功率(10log)与线性值互转", build: buildDbLinear },
  { id: "bandwidth", icon: "rise-time", title: "带宽/上升时间计算", desc: "一阶带宽 BW≈0.35/tr 与上升时间互转", build: buildBandwidth },
  { id: "audio-db", icon: "speaker", title: "音频电平/声压换算", desc: "Vp/Vpp/Vrms、mW、dBm/dBu/dBV、增益(V/V·dB·Np) 与 dB SPL 声压级互转", build: buildAudioDb },
  { id: "led-resistor", icon: "led", title: "LED 串联电阻计算器", desc: "根据电源电压、LED 压降和电流计算限流电阻", build: buildLedResistor },
  { id: "ohm", icon: "ohm", title: "欧姆定律计算器", desc: "已知电压电流求电阻与功率", build: buildOhm },
  { id: "filter", icon: "filter-curve", title: "低通/高通滤波器计算器", desc: "RC 低通/高通截止频率计算", build: buildFilter },
  { id: "number-base", icon: "binary", title: "数制转换", desc: "二进制/八进制/十进制/十六进制互转", build: buildNumberBase },
  { id: "parallel-series-cap", icon: "capacitor-parallel", title: "串联和并联电容器计算器", desc: "多个电容器的串联/并联总容量", build: buildParallelSeriesCapacitor },
  { id: "parallel-series-res", icon: "resistor-parallel", title: "并联和串联电阻器计算器", desc: "多个电阻器的串联/并联总电阻", build: buildParallelSeriesResistor },
  { id: "reactance", icon: "reactance", title: "电抗计算器", desc: "计算感抗 XL、容抗 XC 与导纳", build: buildReactance },
  { id: "smd-resistor", icon: "smd-resistor", title: "SMD 电阻器代码计算器", desc: "三位/四位代码与 EIA-96 代码解读", build: buildSmdResistor },
  { id: "smd-capacitor", icon: "smd-capacitor", title: "SMD 电容器代码计算器", desc: "三位电容代码换算", build: buildSmdCapacitor },
  { id: "color-code", icon: "color-bands", title: "电阻器色码计算器", desc: "四/五/六环电阻色环值计算", build: buildColorCode },
  { id: "thermistor", icon: "thermistor", title: "热敏电阻计算器", desc: "NTC B 值温度换算", build: buildThermistor },
  { id: "time-constant", icon: "rc-charge", title: "时间常数计算器", desc: "RC 电路时间常数 τ 计算", build: buildTimeConstant },
  { id: "three-phase", icon: "three-phase", title: "三相功率计算器", desc: "三相交流系统的视在/有功/无功功率", build: buildThreePhase },
  { id: "frequency-wavelength", icon: "wavelength", title: "频率波长换算", desc: "频率与真空波长互转", build: buildFrequencyWavelength },
  { id: "wire-gauge", icon: "wire-gauge", title: "线径换算器", desc: "AWG 与英寸/毫米/圆密耳换算", build: buildWireGauge },
  { id: "trace-impedance", icon: "microstrip", title: "走线阻抗计算器", desc: "微带线/带状线等 7 种结构特性阻抗与线宽互算（含嵌入与耦合型）", build: buildTraceImpedance },
  { id: "pcb-trace-width", icon: "pcb-trace", title: "PCB 印制线宽度计算器", desc: "基于 IPC-2221 的载流线宽估算", build: buildPcbTraceWidth },
  { id: "length", icon: "ruler", title: "长度换算", desc: "毫米/厘米/米/英寸/密耳/英尺/码/英里互转", build: (h) => buildUnitConverter(h, UNITS.length, "mm", "mil", "mm") },
  { id: "weight", icon: "scale", title: "重量换算", desc: "毫克/克/千克/吨/盎司/磅互转", build: (h) => buildUnitConverter(h, UNITS.weight, "g", "oz", "g") },
  { id: "volume", icon: "beaker", title: "体积和容量换算", desc: "毫升/升/立方米/美制加仑互转", build: (h) => buildUnitConverter(h, UNITS.volume, "ml", "l", "mL") },
  { id: "temperature", icon: "thermometer", title: "温度换算", desc: "摄氏/华氏/开尔文互转", build: (h) => buildUnitConverter(h, UNITS.temperature, "c", "f", "°C") },
  { id: "pressure", icon: "gauge", title: "压力换算", desc: "Pa/kPa/MPa/bar/atm/psi/mmHg 互转", build: (h) => buildUnitConverter(h, UNITS.pressure, "kpa", "psi", "kPa") },
  { id: "energy", icon: "bolt", title: "能量换算", desc: "J/kJ/Wh/kWh/BTU/cal/kcal 互转", build: (h) => buildUnitConverter(h, UNITS.energy, "j", "kwh", "J") },
  { id: "force", icon: "force", title: "力的换算", desc: "N/kN/mN/kgf/lbf 互转", build: (h) => buildUnitConverter(h, UNITS.force, "n", "lbf", "N") },
  { id: "power", icon: "plug", title: "功率换算", desc: "mW/W/kW/hp/PS 互转", build: (h) => buildUnitConverter(h, UNITS.power, "w", "hp", "W") },
  { id: "inductance", icon: "coil", title: "电感换算", desc: "nH/µH/mH/H 互转", build: (h) => buildUnitConverter(h, UNITS.inductance, "uh", "nh", "µH") },
  { id: "fraction", icon: "fraction", title: "小数/分数换算", desc: "将小数转换为最接近的分数值", build: buildFraction },
  { id: "checksum", icon: "checksum", title: "校验计算器", desc: "CRC/校验和/异或/MD5/SHA 校验值计算，支持 HEX/字符串/文件输入与 HEX/DEC/BIN 输出", build: buildChecksum },
];
