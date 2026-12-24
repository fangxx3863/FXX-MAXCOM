/**
 * 窗口可视区的宽高（CSS 像素）。不用 innerWidth / innerHeight：手机上内容一超宽它们就跟着变大，
 * 拿来判断「超出屏幕多少」会永远得出没超。没有布局的测试环境退回 inner*。
 */
export const viewW = (): number => document.documentElement.clientWidth || window.innerWidth;
export const viewH = (): number => document.documentElement.clientHeight || window.innerHeight;
