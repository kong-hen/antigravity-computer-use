# Computer Use API 参考（macOS & Windows）

本文档提供 `computer-use-cua` MCP 服务 `js` 工具运行时内注入的 macOS / Windows 双平台完整 TypeScript 接口签名与 xdotool 风格按键名称对照表。

---

## 一、TypeScript 接口签名

### 1. 基础类型与选项

```typescript
type Vec2 = [x: number, y: number];
type Direction = "up" | "down" | "left" | "right" | "u" | "d" | "l" | "r";
type SelectionType = "text" | "cursor_before" | "cursor_after";
type MouseButton = "left" | "right" | "middle" | "l" | "r" | "m";

type ObservationOptions = {
  /** 为 false 时仅返回结果供变量使用，不自动向工具输出写入文本或图像 */
  emit?: boolean;
};

type StateOptions = ObservationOptions & {
  /** 为 true 时跳过行级增量 Diff，强制返回完整控件树 */
  disableDiffing?: boolean;
};

type ScreenshotInputOptions = {
  /** 可选：基于指定截图 ID（如 "shot-1"）的左上角作为坐标原点（多屏幕/多窗口截图时推荐） */
  screenshotId?: string;
};

type ClickOptions = ScreenshotInputOptions & {
  mouseButton?: MouseButton;
  clickCount?: number;
  /** 点击期间按住的修饰键（xdotool 风格，如 "super"、"ctrl"、"shift"） */
  key?: string;
  /** 每次按下的持续毫秒数 */
  durationMs?: number;
};

type DragOptions = ScreenshotInputOptions & {
  steps?: number;
};

type ScrollOptions = ScreenshotInputOptions & {
  pages?: number;
  pixels?: number;
};

type PasteOptions = {
  format?: "text" | "md" | "html";
};

type PressKeyOptions = {
  durationMs?: number;
};

type SelectTextOptions = {
  prefix?: string;
  suffix?: string;
  selectionType?: SelectionType;
};
```

### 2. 应用信息、状态与截图结构

```typescript
type WindowBounds = {
  x: number;
  y: number;
  width: number;
  height: number;
};

type WindowInfo = {
  id: number;
  app?: string;
  displayName?: string;
  pid?: number;
  title?: string;
  bounds?: WindowBounds;
};

type AppInfo = {
  id: string;
  displayName?: string;
  path?: string;
  pid?: number;
  isRunning?: boolean;
  windows?: WindowInfo[];
};

type Screenshot = {
  id?: string;
  path: string;
  url: string; // file://...
  data_url?: string;
  bytes?: Uint8Array;
  width?: number;
  height?: number;
  originX?: number;
  originY?: number;
};

type StateAndScreenshot = {
  state: string;
  screenshot?: Uint8Array;
  screenshotError?: string;
};

type State = {
  apps: AppInfo[];
  browsers: unknown[];
  errors?: string[];
};

type PermissionsStatus = {
  accessibility: boolean;
  screenRecording: boolean;
  platform?: "mac" | "windows";
  dpiAwareness?: string;
  isElevated?: boolean;
  uipiNote?: string;
};
```

### 3. `App` 实例接口（推荐）

```typescript
interface App {
  readonly id: string;
  readonly displayName?: string;
  readonly pid?: number;
  readonly windowId?: number | string;

  /** 获取当前应用或窗口的 Accessibility / UIA 文本树（默认返回相对上次的增量 Diff） */
  getAXState(options?: StateOptions): Promise<string>;
  /** 获取应用或窗口截图（返回 PNG 二进制 Uint8Array） */
  getScreenshot(options?: ObservationOptions): Promise<Uint8Array>;
  /** 同时获取最新控件树与截图 */
  getAXStateAndScreenshot(options?: StateOptions): Promise<StateAndScreenshot>;

  /** 点击元素索引或坐标 [x, y] */
  click(target: number | Vec2, options?: ClickOptions): Promise<void>;
  /** 从起点坐标拖拽到终点坐标 */
  drag(from: Vec2, to: Vec2, options?: DragOptions): Promise<void>;
  /** 在元素索引或坐标处滚动（第三参数支持页数数字或 { pages?, pixels?, screenshotId? }） */
  scroll(target: number | Vec2, direction: Direction, distance?: number | ScrollOptions): Promise<void>;
  /** 直接设置可编辑控件的值（macOS AXValue / Windows UIA ValuePattern） */
  setValue(elementIndex: number, value: string): Promise<void>;
  /** 向当前焦点发送文本；可选传 elementIndex 先聚焦 */
  typeText(text: string, elementIndex?: number): Promise<void>;
  /** 通过系统剪贴板粘贴内容并在完成后自动恢复原剪贴板 */
  paste(text: string, options?: PasteOptions): Promise<void>;
  /** 向目标应用发送按键或组合键（xdotool 风格语法） */
  pressKey(key: string, options?: PressKeyOptions): Promise<void>;
  /** 在可编辑控件中选中指定文本或移动光标 */
  selectText(elementIndex: number, text: string, options?: SelectTextOptions): Promise<void>;
  /** 触发元素在控件树中显式暴露的辅助动作（禁止盲猜动作名） */
  performSecondaryAction(elementIndex: number, action: string): Promise<void>;
}
```

### 4. `cua` 全局入口（推荐）

```typescript
declare const cua: {
  initialize(options?: ObservationOptions): Promise<State>;
  getState(options?: ObservationOptions): Promise<State>;
  listApps(options?: ObservationOptions): Promise<AppInfo[]>;
  /** 枚举当前桌面所有顶层可见窗口（macOS & Windows 均支持） */
  listWindows(options?: ObservationOptions): Promise<WindowInfo[]>;
  /**
   * 绑定目标应用或窗口：
   * - 字符串：应用展示名、Bundle ID、.app 路径或 Windows .exe 名
   * - 对象：{ windowId }（推荐用于 Windows 多窗口精确定位）
   */
  getApp(target: string | { windowId: number | string; app?: string }, options?: StateOptions): Promise<App>;
  checkPermissions(): Promise<PermissionsStatus>;
  computer: {
    target: "mac" | "windows";
    launch_app(input: { app: string } | string): Promise<void>;
    get_screenshot(): Promise<Screenshot[]>;
  };
};
```

### 5. `sky` 经典兼容接口

```typescript
type SkyAppState = {
  app: string;
  displayName?: string;
  pid?: number;
  text: string;
  screenshot: Screenshot | null;
  screenshotError?: string;
};

declare const sky: {
  target: "mac" | "windows";
  list_apps(options?: ObservationOptions): Promise<AppInfo[]>;
  get_app_state(args: {
    app: string;
    disableDiff?: boolean;
    includeScreenshot?: boolean;
    emit?: boolean;
  }): Promise<SkyAppState>;
  click(args: {
    app: string;
    element_index?: number;
    x?: number;
    y?: number;
    screenshot_id?: string;
    mouse_button?: MouseButton;
    click_count?: number;
    key?: string;
    duration?: number;
  }): Promise<void>;
  drag(args: {
    app: string;
    from_x: number;
    from_y: number;
    to_x: number;
    to_y: number;
    screenshot_id?: string;
  }): Promise<void>;
  scroll(args: {
    app: string;
    element_index?: number;
    x?: number;
    y?: number;
    screenshot_id?: string;
    direction: Direction;
    pages?: number;
    pixels?: number;
  }): Promise<void>;
  set_value(args: { app: string; element_index: number; value: string }): Promise<void>;
  type_text(args: { app: string; text: string; element_index?: number }): Promise<void>;
  paste(args: { app: string; text: string; format?: "text" | "md" | "html" }): Promise<void>;
  press_key(args: { app: string; key: string; duration?: number }): Promise<void>;
  select_text(args: {
    app: string;
    element_index: number;
    text: string;
    prefix?: string;
    suffix?: string;
    selection_type?: SelectionType;
  }): Promise<void>;
  perform_secondary_action(args: { app: string; element_index: number; action: string }): Promise<void>;
};
```

### 6. `nodeRepl` 输出辅助接口

```typescript
declare const nodeRepl: {
  /** 向工具结果写入文本（对象请先 JSON.stringify） */
  write(value: unknown): void;
  /** 向工具结果附带图像（支持 file:// URL、路径、Bytes 或 { bytes, mimeType }） */
  emitImage(
    input: string | Uint8Array | Buffer | { bytes: Uint8Array | Buffer; mimeType?: string },
  ): Promise<void>;
};
```

---

## 二、xdotool 风格按键与跨平台修饰键对照表

| 类别 | 常用键名 / 别名 | macOS 映射 | Windows 映射 |
| :--- | :--- | :--- | :--- |
| **修饰键** | `super`、`cmd`、`command`、`win` | Command (⌘) | Windows 键 (`VK_LWIN`) |
| | `ctrl`、`control`、`Control_L` | Control (⌃) | Ctrl (`VK_LCONTROL`) |
| | `alt`、`option`、`Alt_L` | Option (⌥) | Alt (`VK_LMENU`) |
| | `shift`、`Shift_L` | Shift (⇧) | Shift (`VK_LSHIFT`) |
| **常用快捷键示例** | 复制 / 粘贴 / 全选 / 撤销 | `"super+c"` / `"super+v"` / `"super+a"` / `"super+z"` | `"ctrl+c"` / `"ctrl+v"` / `"ctrl+a"` / `"ctrl+z"` |
| | 关闭窗口 / 打开运行或搜索 | `"super+w"` / `"super+space"` | `"alt+F4"` / `"super+r"` |
| **控制键** | `Return`、`Enter`、`Tab`、`Escape`、`BackSpace`、`Delete`、`Insert`、`Space` | 对应系统虚拟键码 | 对应 Win32 `VK_*`（扩展键自动设 `EXTENDEDKEY`） |
| **导航与功能键** | `Up`、`Down`、`Left`、`Right`、`Home`、`End`、`Page_Up`、`Page_Down`、`F1`–`F24` | 对应方向与功能键 | 对应扩展方向键与 `VK_F1`–`VK_F24` |
| **小键盘** | `KP_0`–`KP_9`、`KP_Enter` | 对应数字小键盘键码 | `VK_NUMPAD0`–`VK_NUMPAD9` / `VK_RETURN` |
| **普通字符** | `a`–`z`、`0`–`9`、常用标点 | 单字符与 Shift 符号 | US QWERTY `VK` + 按需 `Shift` |
