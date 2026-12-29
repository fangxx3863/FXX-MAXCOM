// 与 maxcom_core::plot::analysis 对应。下标从零开始，null 选择数学通道。
export type Mode = "time" | "fft" | "xy";
export type Row = (number | null)[];
export interface AnalysisQuery {
  config: {
    length: number;
    x: number | null;
    y: number | null;
    formula: string;
    external: boolean;
    trigger: {
      mode: "off" | "auto" | "normal" | "single";
      edge: "rising" | "falling" | "above" | "below";
      level: number;
      channel: number;
      pre: number;
      arm: number;
    };
  };
  fft: { window: "rect" | "hann" | "hamming"; db: boolean; rate: number } | null;
  rows: Row[];
  seed: number;
  held: boolean;
}

export interface Analysis {
  status: "live" | "waiting" | "collecting" | "fired" | "latched";
  trigger: number | null;
  count: number;
  series: Row[];
  peak: { bin: number; frequency: number; amplitude: number } | null;
}

export interface AnalysisApi {
  plotAnalysis?(query: AnalysisQuery | null): Promise<Analysis | null>;
}
