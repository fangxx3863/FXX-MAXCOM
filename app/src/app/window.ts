// 桌面窗口控制与窗口状态恢复。
import { t } from "../i18n";
import { IS_TAURI } from "../api";
import { requestQuit, settings } from "./tabs";

export function wireWindow() {
  // ── 自绘标题栏：最小化 / 最大化 / 关闭（Tauri 权限已在 capabilities 开启）──
  if (IS_TAURI) {
    void import("@tauri-apps/api/window").then(({ getCurrentWindow, availableMonitors }) => {
      const win = getCurrentWindow();
      document.getElementById("win-min")?.addEventListener("click", () => void win.minimize());
      document.getElementById("win-max")?.addEventListener("click", () => void win.toggleMaximize());
      document.getElementById("win-close")?.addEventListener("click", () => void win.close());
      // 关闭程序：正在烧录 / 传输文件，或有未保存的捕获时，先确认再退
      void win.onCloseRequested(async (event) => {
        event.preventDefault(); // 一律先拦截，再异步判定（防 await 期间窗口已关）
        await requestQuit(() => win.destroy());
      });
      // WebView2 在同一按钮内微移也可能触发 pointerenter → pointerleave。
      // .nc-hover 只由原生命中更新，网页自身的悬停交给 CSS :hover。
      const controls = document.getElementById("win-controls")!;
      const buttons = [...controls.querySelectorAll("button")];
      let lastRatio = 0;
      const syncCaptionRatio = () => {
        const ratio = window.devicePixelRatio;
        if (ratio && ratio !== lastRatio) {
          lastRatio = ratio;
          void win.emit("window://caption-ratio", ratio);
        }
      };
      void win.listen<string | null>("window://caption-hover", ({ payload }) => {
        for (const btn of buttons) btn.classList.toggle("nc-hover", btn.id === payload);
      }).then(() => {
        syncCaptionRatio();
        window.addEventListener("resize", syncCaptionRatio);
      });
      const updateMaximize = async () => {
        const btn = document.getElementById("win-max")!;
        const maxed = await win.isMaximized();
        btn.classList.toggle("maxed", maxed);
        btn.title = t(maxed ? "win.restore" : "win.maximize");
      };
      void updateMaximize();
      void win.onResized(() => {
        void updateMaximize();
        scheduleSaveWindowState();
      });
      void win.onMoved(() => {
        scheduleSaveWindowState();
      });

      // ── 记忆与恢复上次关闭时的窗口尺寸和位置 ──
      const WINDOW_STATE_KEY = "maxcom_window_state";
      interface WindowState {
        x: number;
        y: number;
        width: number;
        height: number;
        maximized: boolean;
      }

      let saveTimer: ReturnType<typeof setTimeout> | null = null;
      function scheduleSaveWindowState() {
        if (!settings.current.rememberWindowState) return;
        if (saveTimer) clearTimeout(saveTimer);
        saveTimer = setTimeout(() => {
          void (async () => {
            try {
              const maxed = await win.isMaximized();
              if (maxed) {
                const raw = localStorage.getItem(WINDOW_STATE_KEY);
                const prev: Partial<WindowState> = raw ? JSON.parse(raw) : {};
                localStorage.setItem(WINDOW_STATE_KEY, JSON.stringify({ ...prev, maximized: true }));
                return;
              }
              const pos = await win.outerPosition();
              const size = await win.outerSize();
              if (size.width > 100 && size.height > 100) {
                const state: WindowState = {
                  x: pos.x,
                  y: pos.y,
                  width: size.width,
                  height: size.height,
                  maximized: false,
                };
                localStorage.setItem(WINDOW_STATE_KEY, JSON.stringify(state));
              }
            } catch {
              // 忽略读取或保存失败
            }
          })();
        }, 300);
      }

      // 启动时恢复窗口位置与尺寸
      void (async () => {
        try {
          if (!settings.current.rememberWindowState) return;
          const raw = localStorage.getItem(WINDOW_STATE_KEY);
          if (!raw) return;
          const saved = JSON.parse(raw) as Partial<WindowState>;
          if (
            typeof saved.width === "number" &&
            typeof saved.height === "number" &&
            typeof saved.x === "number" &&
            typeof saved.y === "number" &&
            saved.width >= 300 &&
            saved.height >= 200
          ) {
            const monitors = await availableMonitors();
            const isVisibleOnAnyMonitor = monitors.some((m: any) => {
              const mx = m.position.x;
              const my = m.position.y;
              const mw = m.size.width;
              const mh = m.size.height;
              return (
                saved.x! + saved.width! > mx + 100 &&
                saved.x! < mx + mw - 100 &&
                saved.y! + saved.height! > my + 100 &&
                saved.y! < my + mh - 100
              );
            });
            if (isVisibleOnAnyMonitor || monitors.length === 0) {
              const { PhysicalPosition, PhysicalSize } = await import("@tauri-apps/api/dpi");
              await win.setSize(new PhysicalSize(saved.width, saved.height));
              await win.setPosition(new PhysicalPosition(saved.x, saved.y));
            }
          }
          if (saved.maximized) {
            await win.maximize();
          }
        } catch {
          // 恢复失败则采用默认布局
        }
      })();
    });
  } else {
    document.getElementById("win-controls")?.classList.add("hidden");
  }
}
