// 当前会话的全局右键菜单。
import { t } from "../i18n";
import { openPopupWindow } from "../api";
import { openContextMenu, commonEditItems, writeClipboard, type CtxItem } from "../contextmenu";
import { sessions, activeId } from "./tabs";

export function wireContextMenu() {
  // ── 全局右键菜单（绘图导出等）；Shift+右键保留原生菜单调试 ──
  window.addEventListener("contextmenu", (e) => {
    const me = e as MouseEvent;
    if (me.shiftKey) return;
    me.preventDefault();
    const tv = me.target as HTMLElement;
    if (tv instanceof HTMLInputElement || tv instanceof HTMLTextAreaElement) tv.focus();
    const items: CtxItem[] = [];
    const S = sessions.get(activeId);
    // 捕获中的按钮：点击 = 保存，放弃放在右键
    const capBtn = tv.closest?.("#capture-bin-btn.recording, #capture-log-btn.recording");
    if (S && capBtn) {
      const bin = capBtn.id === "capture-bin-btn";
      items.push({
        icon: "trash",
        label: t(bin ? "log.captureBin.discard" : "log.captureLog.discard"),
        hint: t("log.capture.discard.hint"),
        action: () => void S.discardCapture(bin).catch(S.saveFailed),
      });
      openContextMenu(items, me.clientX, me.clientY);
      return;
    }
    // 终端页：右键走 xterm 选区/粘贴（xterm 内部选区不是 DOM 选区，commonEditItems 识别不到，
    // 且粘贴应经 onData 发往端口而非改 input 值）
    if (S && S.currentPage === "terminal" && tv.closest?.(".term-host")) {
      const tpage = S.terminalPage;
      items.push({
        icon: "copy",
        label: t("ctx.copy"),
        enabled: !!tpage && tpage.getSelectionText().length > 0,
        action: () => {
          const text = tpage?.getSelectionText();
          if (text) void writeClipboard(text).then((ok) => ok || S.setHint(t("ctx.copy.fail")));
        },
      });
      items.push({
        icon: "paste",
        label: t("ctx.paste"),
        hint: t("ctx.paste.hint"),
        action: () =>
          void navigator.clipboard
            .readText()
            .then((text) => tpage?.pasteTerm(text))
            .catch(() => S.setHint(t("ctx.paste.failTerm"))),
      });
      items.push({ icon: "select-all", label: t("ctx.selectAll"), action: () => tpage?.selectAllTerm() });
    } else {
      if (S && S.currentPage === "plot") {
        const cell = tv.closest?.(".plot-cell") as HTMLElement | null;
        if (cell) {
          const chAttr = cell.dataset.ch;
          items.push({
            icon: "image",
            label: t("ctx.copyPng"),
            hint: t("ctx.copyPng.hint"),
            action: () => void S.plotPage.copyChartPng(chAttr === undefined ? null : Number(chAttr)),
          });
          items.push({
            icon: "file-csv",
            label: t("ctx.exportCsv"),
            hint: chAttr === undefined ? t("ctx.exportCsv.all") : S.plotPage.labelFor(Number(chAttr)),
            action: () => void S.plotPage.exportCsv(chAttr === undefined ? null : Number(chAttr)),
          });
          items.push({
            label: t("ctx.exportCsvView"),
            hint: t("ctx.exportCsv.all"),
            action: () => void S.plotPage.exportCsv(null, true),
          });
          items.push({ sep: true });
        } else if (tv.closest?.("#plot-bars") || tv.closest?.("#plot-holder")) {
          items.push({
            icon: "file-csv",
            label: t("ctx.exportCsv"),
            hint: t("ctx.exportCsv.all"),
            action: () => void S.plotPage.exportCsv(null),
          });
          items.push({ sep: true });
        }
      }
      items.push(...commonEditItems((msg) => S?.setHint(msg)));
    }
    // 顶置弹出接收窗口（收发页/终端页右键）：独立置顶小窗实时显示本会话接收区
    if (S && S.connected && (S.currentPage === "terminal" || S.currentPage === "logview")) {
      items.push({ sep: true });
      items.push({
        icon: "pin",
        label: t("ctx.popupReceive"),
        hint: t("ctx.popupReceive.hint"),
        action: () =>
          void openPopupWindow(
            S.id, S.currentPage === "terminal" ? "terminal" : "logview", () => void S.reclaimPty(), S.encodingDd.value,
          ).catch((e) => S.setHint(t("ctx.popupReceive.fail", { e }))),
      });
    }
    openContextMenu(items, me.clientX, me.clientY);
  });
}
