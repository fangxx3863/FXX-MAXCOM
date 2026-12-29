// 设备下拉（串口 / 探针 / USB / HID）的刷新规则。
import type { DropdownHandle, DropdownItem } from "./dropdown";
import { t } from "./i18n";

/** 见过的设备名：拔掉之后仍能认出是哪一台 */
const names = new Map<string, string>();

/**
 * 用新列表刷新下拉。正选着的设备不在了就留着它并注明「未接入」，绝不悄悄换成另一台；
 * 还什么都没选过时才取第一个。
 */
export function setDeviceItems(dd: DropdownHandle, kind: "port" | "probe" | "usb" | "hid", items: DropdownItem[], missingLabel?: string): void {
  for (const i of items) names.set(`${kind} ${i.value}`, i.label);
  const cur = dd.value;
  if (cur && !items.some((i) => i.value === cur)) {
    const name = missingLabel ?? names.get(`${kind} ${cur}`) ?? cur.split("|")[0]; // HID 键在 | 之后是给程序看的
    items = [...items, { value: cur, label: t("conn.notPresent", { name }) }];
  }
  dd.setItems(items);
}
