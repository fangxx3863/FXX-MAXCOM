// SSH 私钥和映射绑定当前标签页，不进入通用快照、复制或 MCP 配置。
import { IS_TAURI, type SessionApi } from "./api";
import { engineText } from "./enginetext";
import { t } from "./i18n";
import type { SshForward, SshOptions } from "./types";

function readPort(input: HTMLInputElement): number | null {
  const text = input.value.trim();
  const value = Number(text);
  return /^\d+$/.test(text) && value >= 1 && value <= 65535 ? value : null;
}

export class SshSettings {
  private key?: SshOptions["sshKey"];
  private forwards: SshForward[] = [];
  private online = false;
  private applying = false;

  constructor(private root: HTMLElement, private api: SessionApi) {
    this.wireKey();
    this.wireMapping();
    for (const dialog of root.querySelectorAll<HTMLDialogElement>(".ssh-dialog")) {
      // 弹窗内的快捷键不应误关会话或触发后台页面。
      dialog.addEventListener("keydown", (e) => e.stopPropagation());
      dialog.querySelector(".ssh-cancel")!.addEventListener("click", () => dialog.close());
    }
  }

  private q<T extends HTMLElement = HTMLElement>(id: string): T {
    return this.root.querySelector<T>("#ssh-" + id)!;
  }

  options(): SshOptions {
    return { sshKey: this.key, sshForwards: this.forwards };
  }

  sync(visible: boolean, busy: boolean, online: boolean) {
    this.online = online;
    this.q("pass").classList.toggle("hidden", !visible || !!this.key);
    this.q("key-btn").classList.toggle("hidden", !visible);
    const button = this.q<HTMLButtonElement>("map-btn");
    button.classList.toggle("hidden", !visible);
    button.disabled = busy;
    const dialog = this.q<HTMLDialogElement>("map-dialog");
    if (dialog.open) this.updateStatus();
  }

  private wireKey() {
    const btn = this.q<HTMLButtonElement>("key-btn");
    const dialog = this.q<HTMLDialogElement>("key-dialog");
    const path = this.q<HTMLInputElement>("key-path");
    const phrase = this.q<HTMLInputElement>("key-passphrase");
    const error = this.q("key-error");
    const browse = this.q<HTMLButtonElement>("key-browse");
    browse.disabled = !IS_TAURI;
    path.addEventListener("input", () => { phrase.value = ""; });
    btn.addEventListener("click", () => {
      path.value = this.key?.path ?? "";
      phrase.value = this.key?.passphrase ?? "";
      error.textContent = "";
      dialog.showModal();
    });
    dialog.addEventListener("close", () => { phrase.value = ""; });
    browse.addEventListener("click", async () => {
      try {
        const { open } = await import("@tauri-apps/plugin-dialog");
        const file = await open({ directory: false, multiple: false });
        if (dialog.open && typeof file === "string") {
          if (file !== path.value) phrase.value = "";
          path.value = file;
          error.textContent = "";
        }
      } catch (e) {
        error.textContent = engineText(e);
      }
    });
    this.q("key-clear").addEventListener("click", () => {
      path.value = phrase.value = error.textContent = "";
      path.focus();
    });
    this.q("key-apply").addEventListener("click", () => {
      const file = path.value.trim();
      if (!file && phrase.value) {
        error.textContent = t("ssh.keyRequired");
        return;
      }
      this.key = file ? { path: file, passphrase: phrase.value || undefined } : undefined;
      const password = this.q<HTMLInputElement>("pass");
      if (this.key) password.value = "";
      password.classList.toggle("hidden", !!this.key);
      btn.textContent = t(this.key ? "ssh.keyActive" : "ssh.credentials");
      btn.classList.toggle("selected", !!this.key);
      dialog.close();
    });
  }

  private updateStatus() {
    this.q("map-state").textContent = t(!IS_TAURI ? "ssh.demo" : this.online ? "ssh.online" : "ssh.offline");
  }

  private wireMapping() {
    const btn = this.q<HTMLButtonElement>("map-btn");
    const dialog = this.q<HTMLDialogElement>("map-dialog");
    const rows = this.q("map-rows");
    const error = this.q("map-error");
    const remote = this.q<HTMLInputElement>("remote-port");
    const local = this.q<HTMLInputElement>("local-port");
    let draft: SshForward[] = [];
    const render = () => {
      rows.replaceChildren(...draft.map((rule, index) => {
        const row = document.createElement("div");
        const label = document.createElement("code");
        label.textContent = "127.0.0.1:" + rule.remote_port + " → 127.0.0.1:" + rule.local_port;
        const remove = document.createElement("button");
        remove.textContent = t("ssh.remove");
        remove.addEventListener("click", () => {
          draft.splice(index, 1);
          error.textContent = "";
          render();
        });
        row.append(label, remove);
        return row;
      }));
    };
    const add = () => {
      const local_port = readPort(local);
      const remote_port = readPort(remote);
      if (!local_port || !remote_port) {
        error.textContent = t("ssh.invalidPort");
        return false;
      }
      if (draft.some((item) => item.local_port === local_port)) {
        error.textContent = t("ssh.duplicate", { port: local_port });
        return false;
      }
      draft.push({ local_port, remote_port });
      remote.value = local.value = error.textContent = "";
      render();
      return true;
    };
    btn.addEventListener("click", () => {
      draft = [...this.forwards];
      remote.value = local.value = error.textContent = "";
      render();
      this.updateStatus();
      dialog.showModal();
    });
    this.q("map-add").addEventListener("click", add);
    dialog.addEventListener("cancel", (event) => { if (this.applying) event.preventDefault(); });
    this.q("map-apply").addEventListener("click", async () => {
      if (btn.disabled) {
        error.textContent = t("ssh.busy");
        return;
      }
      if ((remote.value || local.value) && !add()) return;
      const inputs = dialog.querySelectorAll<HTMLButtonElement | HTMLInputElement>("button, input");
      this.applying = true;
      for (const el of inputs) el.disabled = true;
      try {
        if (this.online) await this.api.setSshForwards(draft);
        this.forwards = draft;
        btn.textContent = t("ssh.map") + (draft.length ? " (" + draft.length + ")" : "");
        btn.classList.toggle("selected", draft.length > 0);
        dialog.close();
      } catch (e) {
        error.textContent = engineText(e);
      } finally {
        this.applying = false;
        for (const el of inputs) el.disabled = false;
      }
    });
  }
}
