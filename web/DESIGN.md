# Web UI 设计规范

一页纸：token、间距、字号、暗色、组件约定。真源是 `src/index.css`（CSS 变量 + Tailwind 4 `@theme`），改这里的数值就改那个文件。

## 原则

- **手机上能用，桌面上好用。** 手机单栏栈式导航、底部固定输入区、选项收进底部弹层；≥ 768px 左栏常驻；≥ 1200px 三栏。
- 视觉克制：中性灰 + 一个强调色（Logo 的蓝）。状态色只表达状态（成功 / 警告 / 危险 / 信息），不做装饰。
- 组件自己写，行为层用 Radix Primitives（焦点管理、键盘可达、ARIA）。图标用 lucide。
- 所有文案走 i18n（`src/i18n/en.json`、`zh.json`，测试保证两份键一致）。

## 品牌与图标

- **名字**：字标写作 `Anycon`（界面上的 `Logo`、页面标题、PWA 名称、iOS 主屏名）。命令、包名、代码里的产品名仍是小写 `anycon`。
- **主标**：一个 A，中间挖出一个 C——A 连着 C，就是 anywhere connect。设计稿原件就放在 `public/`，不由代码生成：

  | 文件 | 用途 |
  |---|---|
  | `logo.svg` | 彩色主标（蓝紫渐变 + 折面高光），界面里的 `Logo` 组件内联的就是它 |
  | `favicon.svg` | 浏览器标签页：单色 `#305CFF`，viewBox 裁到 12–244 让小尺寸下更饱满 |
  | `logo-mono-blue.svg` / `logo-mono-black.svg` / `logo-mono-white.svg` | 单色版（`#305CFF` / `#141B2D` / `#FFFFFF`），给只能用单色的场合：深色底用白，打印 / 浅底用黑 |
  | `icon-192.png` / `icon-512.png` | PWA（`purpose: any`），透明底的彩色主标 |
  | `icon-maskable-512.png` | PWA（`purpose: maskable`）：白底铺满，主标缩到 0.68 以落在直径 80% 的安全圆内 |
  | `apple-touch-icon.png` | iOS 主屏：180px、白底铺满、不带圆角（系统自己套），主标缩到 0.8 |

- 四张 PNG 由 `node web/scripts/icons.mjs` 从 `logo.svg` 渲染（用 e2e 里装好的 Playwright Chromium，根目录 `bun install` 之后即可）。不要手改 PNG。
- 换设计稿：替换 `public/` 里的 SVG → 把外形路径同步到 `src/components/Logo.tsx`（`Logo.test.tsx` 比对三处路径是否一致）→ 重跑脚本出 PNG。
- 所有 SVG 的外形是同一条 evenodd 路径；彩色版的三层渐变都裁在这条路径里面。

界面图标（lucide）：

- **尺寸**：跟在文字旁边的图标（按钮 `sm` / `md`、菜单项、左栏的行、标签页、分段控件、chip、列表行）随指针类型变：粗指针 16px、细指针 14px。写 `size-icon`；按钮、菜单项、左栏的行、标签页、分段控件、chip 上用 `inline-icons`，把直接子元素里的 `size-4` 图标换成 `size-icon`，调用方照写 `size-4`。单独的图标按钮（`icon` / `icon-sm` / `icon-bar`）里的图标两边都是 16px；本来就是 `size-3.5` / `size-3` 的小图标不变。
- **线宽**：用 lucide 的默认值（2），不覆盖，也不写等于默认值的 `strokeWidth={2}`。只有一种例外：≥ 24px 的装饰 / 空状态图标用 `1.5`（`EmptyState` 和工具图片的占位信息自动给，别处写 `strokeWidth={1.5}`）。自己画的 SVG（`StatusDot` 的状态形状和连接图标、图表、进度环、连接示意图、Logo、左栏的钉住图标）按各自的几何需要写，不受这条约束。

## 颜色 token

用 CSS 变量定义，`@theme inline` 映射成 Tailwind 工具类（`bg-bg`、`text-fg-muted`、`border-border`、`bg-accent` …）。`<html class="dark">` 切换暗色；偏好为「跟随系统」时由 `ThemeEffects` 监听 `prefers-color-scheme`。`index.html` 在首帧前加载 `/theme.js` 套用主题，避免闪白（CSP 不允许内联脚本）。

浏览器自己画的部分也跟着实际用的主题，而不只是系统设置：

- `index.html` 声明 `<meta name="color-scheme" content="light dark">`，`:root` / `.dark` 再各自写 `color-scheme`，原生控件、滚动条、首帧画布跟着深浅走。
- `theme-color`（手机地址栏 / 状态栏）在 `index.html` 里按系统深浅写了两条；`theme.js`（首帧前）和 `ThemeEffects`（之后）把两条都改成当前主题的 `--bg`，`color-scheme` 的 meta 也改成当前主题——用户选的主题和系统不同时，按系统给的值不对。这两个颜色在 `index.css`、`theme.js`、`ThemeEffects` 里各写一份，`ThemeEffects.test.tsx` 核对三处一致。
- PWA manifest（`vite.config.ts`）不能按深浅分开写，`background_color` / `theme_color` 取深色的 `--bg` `#121314`：启动画面深底再进浅色页面只是变亮，反过来是一下闪白。
- `:root` 上 `accent-color: var(--accent)`：原生的复选框、单选框、进度条用强调色，不用每个元素单写。

| token | 浅色 | 深色 | 用途 |
|---|---|---|---|
| `bg` | `#ffffff` | `#121314` | 页面底色 |
| `bg-subtle` | `#f7f7f9` | `#191a1b` | 侧栏、卡片底、代码块底 |
| `bg-muted` | `#efeff3` | `#242526` | 行内代码、骨架、禁用底 |
| `bg-hover` | `#f1f1f5` | `#2b2c2d` | 悬停 |
| `surface` | `#ffffff` | `#202122` | 卡片、弹层 |
| `border` / `border-strong` | `#e4e4ea` / `#cfcfd9` | `#2a2b2c` / `#333536` | 分隔线 / 控件边框 |
| `fg-strong` / `fg` / `fg-muted` / `fg-subtle` | `#09090b` / `#17171c` / `#565662` / `#858592` | `#ededed` / `#d4d4d4` / `#a3a3a3` / `#777879` | 要第一眼看到的字 / 正文 / 次要 / 辅助。文字只用前三档（对各级底色和 `accent-subtle` 都 ≥ 4.5:1）；`fg-subtle` 对底色只有 3.2–4.2:1，见下面的规则 |
| `accent` / `accent-hover` / `accent-fg` / `accent-subtle` | `#305cff` / `#2449e0` / `#fff` / `#edf1ff` | `#3d66ff` / `#2f58f0` / `#fff` / `#1b2547` | 主按钮、选中态底、边框 / 焦点环、进度条、开关。取 Logo 的蓝（`#305CFF`），两套主题同一个色相；白字 ≥ 4.5:1，作边框 / 焦点环对各级底色 ≥ 3:1；悬停两套主题都是变深 |
| `accent-text` | `#2850e6` | `#8aa4ff` | 强调色的文字和图标（链接、选中勾、进行中图标）。对各级底色和 `accent-subtle` 都 ≥ 4.5:1；`accent` 做小字不够（深色下只有 3–4.4:1），所以单独一档 |
| `success` / `warning` / `danger` / `info`（各带 `-subtle` 底色） | `#166534` `#a16207` `#b91c1c` `#0b7285` | `#73c991` `#e5ba7d` `#f48771` `#4fb0cf` | 状态；`danger` 同时是危险权限模式的标识色，`info` 在青色一侧，和强调色的蓝分得开。状态色做文字时对各自的 `-subtle` 底和页面底色都 ≥ 4.5:1（浅色 success / danger 因此用 800 / 700 档：chip 是 12px 的字） |
| `success-fg` / `warning-fg` / `danger-fg` | `#fff` | `#121314` | 实心状态色底上的文字和图标（危险按钮、成功按钮、徽章、已完成步骤的圆圈）。深色下状态色是浅色调，白字不到 3:1，所以换成深色字。不要在 `bg-danger` 这类底上写 `text-white` |
| `scrollbar-thumb` | 同 `fg-subtle` | 同 `fg-subtle` | `.scroll-thin` 的滑块（见「滚动条」）；`prefers-contrast: more` 下换成 `fg` |
| `chart-1` / `chart-2` | `#257de0` / `#f47230` | `#338ced` / `#e76624` | 图表的系列色（`ui/LineChart.tsx`），按顺序分配、不循环。状态色不当系列色用。`chart-2` 对浅色底不到 3:1，所以图表都带数据表 |

规则：

- **`fg-strong` 只给要第一眼看到的字**：页面标题、区块里的卡片标题、对话框标题（`h1`–`h3` 默认就是这一档，写了颜色 class 的小号大写分组标题照旧是 `fg-muted`）；左栏和导航里的当前项；用户自己的消息；Markdown 的标题和加粗（外层整段是次要文字时设 `--md-strong: currentColor` 跟着外层，比如思考内容）；数字块里的大号数字；信息面板里的字段值（项目名、分支名这类）。其余都用 `fg`。
- **`fg-subtle` 不做要读的文字。** 它只用于图标、装饰（分隔点、占位的「—」）、禁用态、输入框的占位文字，以及需要 ≥ 3:1 的非文字部件（开关关闭时的轨道、滚动条滑块）。说明、提示、区块标题、步骤名这类要读的字用 `fg-muted`。系统要求更高对比度（`prefers-contrast: more`）时 `fg-subtle` 整个换成 `fg-muted` 的值。
- **强制颜色模式**（Windows 高对比度）下背景色和阴影会被去掉：只靠背景色画出来的东西（状态点、单选的圆点、开关的轨道和滑块、分段控件的选中项、菜单的高亮项）要在 `forced-colors:` 下改用系统色（`CanvasText`、`ButtonText`、`Highlight` / `HighlightText`、`GrayText`），不然整个看不见或分不出状态。
- 不在组件里写十六进制色值，只用 token。需要半透明时用 `color-mix` 或 Tailwind 的 `/` 透明度写法（`border-danger/50`）。
- 权限 `risk`：`safe` → success 色；`normal` → 中性；`dangerous` → danger 色，且会话头部一直显示红色 chip。
- 代码高亮用 shiki 的双主题输出（`github-light` / `dark-plus`），颜色由 `--shiki-light` / `--shiki-dark` 变量切换；diff 的增删底色由 `success` / `danger` 混出。

## 间距

4px 基准（Tailwind 默认 `1 = 0.25rem`）。常用档位：

| 档 | 值 | 用在 |
|---|---|---|
| 1 / 1.5 | 4 / 6px | 图标与文字间距、chip 内边距 |
| 2 / 3 | 8 / 12px | 控件内边距、卡片内小间距、手机页面左右边距 |
| 4 | 16px | 卡片内边距、页面左右边距（桌面 16–24px） |
| 6 / 8 | 24 / 32px | 区块之间 |

- 消息之间的间距是变量 `--msg-gap`（默认 `1.25rem`，紧凑模式 `0.625rem`）。
- 圆角：`sm 6px`（小控件）、`md 10px`（按钮、输入框）、`lg 14px`（卡片、弹层）；用户消息气泡 `rounded-2xl`、`bg-muted` 浅灰底、正文色字；输入框是 `rounded-2xl` 的圆角框。
- 点击目标：任何可点的东西至少 24×24px（细指针上最小的是 28px 的小按钮和图标按钮），粗指针（触屏，`pointer-coarse:`）上 44px；常规控件高 `--control-h`（按钮 `md`、输入框、下拉触发器、左栏的行、菜单项、标签页）：粗指针 36px、细指针 32px，手机输入区按钮 40px。看得见的部分更小的（对话框右上角的关闭按钮 28px）在粗指针上用 `::after` 把点击区扩到 44px，外观不变；扩出去的点击区不互相重叠、不伸出屏幕。句子里的链接不算。
- 安全区（刘海、Home 条；横屏 iPhone 的刘海在左边或右边）是 `index.css` 里的工具类，四个方向都有，和 `p-*` 按 Tailwind 的规则叠：
  - `pt-safe` / `pb-safe` / `pl-safe` / `pr-safe`：那一边只有安全区，给那一边没有别的内边距的元素（顶栏）；
  - `pt-safe-N` / `pb-safe-N` / `pl-safe-N` / `pr-safe-N`：那一边取 N 档间距和安全区的较大值（`pb-safe-4` = `max(1rem, env(safe-area-inset-bottom))`），没有刘海的设备上就是 `pb-4`。元素本来有内边距时用这个：`py-8 pb-safe` 会把底边距盖成安全区，没有刘海时是 0。
  - 弹层渲染在 portal 里、不在外壳里面，外壳让出的安全区管不到它们，要自己让：侧边抽屉在贴屏幕的那一边 `pl-safe` / `pr-safe`，底部弹层 `p-4 pl-safe-4 pr-safe-4 pb-safe-4`；贴着屏幕右边的关闭按钮位置也取 `max(0.5rem, env(safe-area-inset-right))`（绝对定位从内边距外沿量起，内边距挪不动它）。
- 整页高度用 `100dvh`，键盘弹起时输入区跟随：iOS 本来如此；Android Chrome 默认只缩可视视口、不缩布局视口（`100dvh` 不变，输入区被键盘盖住，靠滚动露出来），所以 `index.html` 的 viewport 带 `interactive-widget=resizes-content`，让布局视口随键盘缩小。

## 字号：三档

整个界面用 `rem`，改根字号就整体缩放。外观设置里的「文字大小」写到 `<html data-font>`。「中」不写根字号，用浏览器的默认字号：用户在浏览器设置里调过字号就跟着变；另外两档是它的百分比，不写死像素：

| 档 | 根字号 | 浏览器默认 16px 时 | 说明 |
|---|---|---|---|
| 小 `sm` | `87.5%` | 14px | 信息密度高 |
| 中 `md`（默认） | 不设（浏览器默认） | 16px | 正文 `0.9375rem` ≈ 15px |
| 大 `lg` | `112.5%` | 18px | 手机上阅读更舒服 |

字号一律用 `rem` / `em`，不用 `px`（`px` 不随用户的字号设置变）。`h1`–`h3` 在 base 层带 `text-wrap: balance`，折行时各行长短接近；不给带底色或边框的块用它（它不改变块的宽度，右边会空出一截）。

固定的层级（相对根字号）：

| 层级 | 写法 | 粗指针（触屏） | 细指针（鼠标 / 触控板） |
|---|---|---|---|
| 页面标题 | `text-xl` / 600 | 20px | 20px |
| 对话正文、Markdown | `0.9375rem` | 15px | 15px |
| 界面文字（左栏、菜单、按钮、输入框、标签页、列表行、表格） | `text-sm` | 14px | **13px** |
| 小控件的字（按钮 `sm`） | `text-control-sm` | 13px | **12px** |
| 辅助信息、区块标题（`0.75rem / 600 / 大写 / 字距`） | `text-xs` | 12px | 12px |
| 代码 | `--font-mono`，`0.8125rem` | 13px | 13px |

像素是根字号 16px（「中」档）时的值。`text-sm` 就是「界面文字」这一档：细指针下 `index.css` 把 Tailwind 的 `--text-sm`（和它的行高，收到 18px）改成 `0.8125rem`，所有 `text-sm` 一起变，调用方不写 `pointer-fine:`。「文字大小 = 小」时不叠加：那一档根字号已经是 87.5%，再缩一级界面文字只剩 11.4px，所以 `html[data-font='sm']` 下 `--text-sm` 保持 `0.875rem`（12.25px）；三档的界面文字是 12.25 / 13 / 14.6px，仍然单调。输入框在粗指针上至少 16px（防 iOS 聚焦放大）不受影响。中文回退到 PingFang SC / Noto Sans CJK / 微软雅黑。

## 暗色

- 底色和边框取自 VS Code「2026 Dark」（`extensions/theme-defaults/themes/2026-dark.json`）：编辑器底 `#121314` → 侧栏 `#191a1b` → 弹层 / 卡片 `#202122`，边框 `#2a2b2c`；层次靠明度差而不是阴影。
- 文字比主题自带的 `#bfbfbf` / `#8c8c8c` 亮一档：`fg-strong` `#ededed`、`fg` `#d4d4d4`、`fg-muted` `#a3a3a3`、`fg-subtle` `#777879`，对 `bg` 依次约 15.9 / 12.6 / 7.4 / 4.2:1。原来的正文在深底上发灰、标题和正文分不出层级；四档拉开之后，`fg-muted` 对最亮的 `bg-hover` 也有 5.5:1，菜单高亮项里的小字说明不用再换颜色。
- 强调色和浅色主题同一个色相，取 Logo 的蓝：`accent` `#3d66ff`（比 Logo 的 `#305CFF` 稍亮，作焦点环对 `bg-hover` 才到 3:1；白字 4.6:1），悬停变深到 `#2f58f0`；作文字 / 图标用 `accent-text` `#8aa4ff`。主按钮、链接、选中态、焦点环、进度条、开关因此是同一种蓝，和 Logo 一致。
- 代码高亮用 shiki 的 `dark-plus`（VS Code 的 token 配色）。
- `fg-subtle` 没有直接用主题的 `disabledForeground`（`#555555`，对比度不到 3:1），提亮到 `#777879`。
- 阴影在深色下加深并拉大，只用于浮层（菜单、对话框、toast）。阴影在强制颜色模式下会被去掉，不能拿它表达状态。
- 图片 / 二维码这类自带底色的内容保持原样（二维码固定白底黑块，保证可扫）。

## 组件约定

- **按钮** `Button`（长得像按钮的链接用 `buttonClass(variant, size)`，不抄 class）：`primary`（每个区域至多一个）/ `secondary` / `outline` / `ghost` / `danger` / `outline-danger` / `success`；高度随指针类型变：`sm` 32 / 28px（细指针下字 12px）、`md` 36 / 32px、`icon` 36 / 32px（粗指针 / 细指针），`icon-sm` 两边都是 28px，`lg` 两边都是 44px（登录、配对页的主操作）；`icon-bar` 是顶栏里的图标按钮，粗指针同 `icon`（36px）、细指针同 `icon-sm`（28px）。顶栏 `PageHeader` 高 `--header-h`：粗指针 48px、细指针 40px，里面的文字按钮用 `sm`、图标按钮用 `icon-bar`；左栏顶部 Logo 那一行在细指针下也是 40px，下沿和顶栏的分隔线对齐。加载态（`loading`）显示转圈、外观同禁用、点了没反应（也不提交表单），但不设 `disabled`：禁用的按钮会丢掉焦点，键盘用户按下去焦点就掉回 `<body>`；用 `aria-disabled` + `aria-busy` 告诉读屏。每种按钮都有按下态（`active:`）：触屏上没有悬停态，全局又关了点击高亮，没有它按下去没有任何变化。
- **主次**：一行动作里只有一个 `primary`，其余用 `outline`；不常用的旁支（「记成规则」）用 `ghost`、放在行尾（`ml-auto`）。删除这类破坏性但有确认框的动作也放行尾，用 `ghost` 加 `text-danger`，不和主按钮抢。
  - 权限 / 计划 / 提问卡片（`PermissionCard`，「待处理」里是同一张）：第一个 `allow_once`（允许这一次、开始实现、提交回答）是 `primary`；本次会话都允许、拒绝、跳过、继续规划是 `outline`——拒绝不是破坏性操作，不用红色。切到危险模式或看不到补丁内容时（卡片是红色调），允许类选项是 `danger` / `outline-danger`。
  - 清单详情：待验收的项主按钮是「完成」，其余状态是「让 agent 处理」；「完成」「交给 Twin」是 `outline`。
- **`className` 覆盖基础类**：组件把调用方的 `className` 放在最后交给 `cn()`（`ui/cn.ts`，tailwind-merge），同一类属性冲突时调用方的生效（`<Button size="icon" className="rounded-full">` 是圆的）。只把两个 class 都挂上的话，谁生效取决于构建出的 CSS 里的先后。`index.css` 里新加了和 Tailwind 同前缀的工具类或主题值（阴影、动画、内边距一族），要在 `cn.ts` 里登记，不然它不参与合并；`cn.test.ts` 钉着现有的这些。
- **选项控件**：模型 = 下拉（显示 `label`、`description`、默认标记、`tags` 徽章）；思考 = 下拉（只列所选模型的等级）；权限 = 下拉（`risk` 决定图标和颜色，`dangerous` 选中前弹确认框）；其余 `ConfigOption` 折叠进「更多」。输入框下面那一行用无边框的文字按钮（`optionTrigger(false)`），左组项目 / 工作位置 / 权限 / 更多，右组 agent / 模型 / 思考；底部弹层里是撑满一行的带边框按钮。
- **输入框** `Composer`：圆角框里上面是缩略图（点开看大图），下面一行「＋」菜单、输入框（无边框，焦点环画在整个框上）、停止 / 发送（圆形）。「＋」是 Radix DropdownMenu，新入口加成菜单项。
- **目录选择器** `FolderPicker`（新建项目 →「已有目录」）：路径框 +「前往」、上一级按钮、面包屑（不能走出 root，多个 root 时多一个切换下拉）、当前目录一行（可选时有「选择当前目录」）、「显示隐藏目录」开关、子目录列表（`max-h-64` 自己滚动）。每行 ≥ 44px：点目录名进入，右侧「选择」才是选中；已是项目的行灰掉并标项目名；`linkable = false` 的行没有「选择」，目录名下面写一句看得见的原因（daemon 给了具体原因就写它，没给就写笼统的一句）。当前目录不能选时，原因同样是那一行里的文字，「选择当前目录」按钮用 `aria-describedby` 指向它——不只放在悬停提示里，键盘、触屏和读屏都看不到悬停提示。它常被放在 `<form>` 里，自己不用 `<form>`（回车在路径框里单独处理）。
- **分段控件** `Segmented`：`fill` 让它撑满一行、各项等宽、窄屏文字换行（新建项目的三种方式用它，手机上不横向滚动）。样式是「轨道 + 浮起的选中块」：轨道不画边框，是半透明的正文色（`fg/7`），放在哪种底上都分得出来；选中项是卡片底的圆角块，带细阴影和很淡的内描边，文字由 `fg-muted` 换成 `fg`（深色下 surface 和轨道太接近，选中块用 `fg/15`）。不用强调色描边：放在顶栏里太抢眼。强制颜色模式下轨道画 `ButtonText` 边框，选中项是系统高亮色。焦点环画在项目里面（不撑满时外框会横向滚动，往外画会被裁掉）。
- **开关** `Switch`（旁边有说明文字时给 `describedBy`，读屏念完名字再念它）：关着时轨道是 `fg-subtle`，开着是 `accent`，白色滑块；轨道对卡片底、滑块对轨道在两套主题下都 ≥ 3:1，开关状态还看滑块在哪一边。轨道带 1px 透明边框，强制颜色模式下画成 `ButtonText`（开着时轨道是 `Highlight`、滑块 `HighlightText`）。
- **标签页** `Tabs`：Radix 给面板 `tabIndex=0`，所以面板有看得见的焦点环（画在面板里面）；页面上有多组标签时给 `ariaLabel`。
- **消息上的图标操作**（`Messages.tsx` 的 `IconAction`：一轮末尾复制旁边的「从这里分叉」、用户消息下面的「回退到这里」）：只有图标，名字放 `aria-label`。不能用时不设 `disabled`（会丢焦点），用 `aria-disabled` 画成淡色；原因放 `title`，读屏把它当说明读，鼠标悬停看得到；键盘或触屏按下去不执行，用提示条说出原因——悬停提示在键盘和触屏上看不到。一轮末尾那一排一直显示；用户消息下面的只在悬停、键盘聚焦时露出来，触屏（`hover: none`）上一直在，免得每条消息下面都挂一行。
- **复制按钮** `CopyButton`：结果（「已复制」/「复制失败」）写进按钮后面一个只给读屏的 `role="status"`，不用 toast——模态框打开时 App 根节点是 `aria-hidden`，toast 在那里面读屏听不到。失败看得见：图标换成警告、按钮上显示「复制失败」（只有图标的也显示），过一会儿恢复。反馈期间按钮照样能点。只有图标时才设 `aria-label`，显示文字时文字就是名称。
- **状态 chip** `Chip`：圆角胶囊，底色用 `*-subtle`、文字用对应状态色。会话状态：运行中 accent、等待审批 warning、出错 danger、其余中性。同一个状态只说一次：会话卡片上不再另挂「1 个待审批」，等审批的请求有 2 个以上时数量并进状态 chip（「等待审批 · 2」）；左栏会话行首已经是「!」，待审批数是 1 时不画数字，≥ 2 才画（读屏的名称里总有数量）；摘要和标题一样时不显示摘要那一行。`dotOnMobile`：窄屏上文字只留给读屏，看得见的是 `icon`；没给 `icon` 时退成一个按语气着色的圆点——圆点只靠颜色，所以要在窄屏上分得清的状态各给一个不同的图标。
- **状态的形状**（`components/StatusDot.tsx`，状态不只靠颜色）：会话状态各有各的形状——运行中 / 启动中是会呼吸的实心点，空闲是实心点，结束是空心圈，等审批是「!」，排队是钟，中断是暂停，出错是「×」。出错不能画成实心红点：那是「未读」的小红点。节点连接状态也各有图标：已连上是对勾圈，对端离线是断开的云，和 hub 断开是断开的 Wi-Fi，握手失败是拔下的插头，连接中是转圈。形状都画成 `currentColor`、对读屏隐藏，颜色和文字由外面给；顶栏的连接状态和会话状态 chip 用 `dotOnMobile` 并带上这些图标，手机上只剩图标也分得清。顶栏的连接状态（`node-status`）在 ≥ 768px、连接正常时不显示（`md:sr-only`，仍在 DOM 里、读屏读得到）：左栏的节点切换器已经有状态点；其它状态照常显示，手机上一直显示图标。
- **当前项**（左栏里正在看的那一行、导航里的当前去处）：`bg-accent-subtle` 底，外加 `aria-current`；底色在强制颜色模式下会被去掉，所以那时另画一圈 1px 的 outline。左栏的行至少一个常规控件高（粗指针上 44px，细指针 32px），按下时有 `active:` 反馈（触屏上没有悬停态）。
- **分支 chip** `BranchChip`（会话页底部：输入框上方靠右，ADR-34）：`⑂ 分支 ← base ↑N ↓N · N 个未提交`，胶囊保持 chip 大小、外面的按钮至少一个常规控件高（`min-h-control`）；`creating` 转圈 + 文字、`missing` / `failed` 警告图标 + 文字、`kept` / `removed` 中性并带状态词，状态不只靠颜色。手机（< 768px）在「⚙」底部弹层里。
- **单选 / 复选** `RadioChoices` / `CheckboxField`（`ui/Choice.tsx`，Radix RadioGroup / Checkbox）：每项是一整行可点的标签（至少一个常规控件高），可带一行小字说明（`fg-muted`）；归档 / 删除 worktree 的确认框和节点设置的 worktree 删除框用它。单选的圆点在强制颜色模式下画成 `CanvasText`。
- **菜单** `Menu*`（`ui/Menu.tsx`，Radix DropdownMenu）：指针移上去的高亮是 `bg-hover` 底；键盘走到的项另有一圈焦点环，画在项目里面（菜单自己会滚动），和全站一样是 `accent`。单行的项正好一个常规控件高（粗指针 36px、细指针 32px），带说明小字的两行项按内容撑开；`Select` 的列表项和它一致。强制颜色模式下高亮项是 `Highlight` / `HighlightText`。
- **下拉** `Select` / `SelectOption` / `SelectGroup`（`ui/Select.tsx`，Radix Select）：全站只有这一套，不用原生 `<select>`（弹层由系统画，深色主题下颜色、圆角、字号都对不上）。触发器和输入框一个样子：常规控件高（细指针 32px，粗指针 44px）、`border-strong` 边框、`rounded-md`，右侧 `fg-subtle` 的向下箭头，文字放不下就截断；没选时显示 `placeholder`（`fg-subtle`）。弹层和菜单同一套：`surface` 底、选中项前面一个 `accent-text` 的对勾、可带一行小字说明（只在列表里，触发器上不显示）、分组有小标题、项多了自己滚动（细滚动条），高度不超过可用空间；粗指针上每项 ≥ 44px。放在 `Field` 里时自动带上 `aria-describedby`（提示、错误），出错时 `aria-invalid` 让边框变红；要随 `<form>` 提交就给 `name`（渲染一个隐藏输入）。值是字符串，`""` 也是合法的一项（「默认」「不使用」），由组件统一换成内部的占位值，调用处不用管。测试用 `data-testid`（在触发器上）和触发器上的 `data-value` 读当前值；单元测试用 `src/test/select.ts` 的 `chooseOption` / `optionsOf` / `groupsOf` / `waitForOption`，e2e 用 `e2e/helpers/ui.ts` 的 `chooseOption` / `expectChosen`。输入框的候选值（`<datalist>`）不是下拉，照旧用原生的：那里可以自由输入，候选只是提示。
- **折叠段** `Disclosure`（`ui/Disclosure.tsx`）：取代原生 `<details>` 和手写的展开按钮（清单的「已关闭」「重复」分组、权限卡片的「详情」、图表下的数据表、流程里的报告和输出、编辑器的「更多」等）。标题行是一个 `<button aria-expanded aria-controls>`，整行可点，至少一个常规控件高（细指针 32px，粗指针 44px）；箭头在标题前，收起朝右、展开朝下，转动有过渡，减少动态时直接到终态；标题 `fg-muted`，悬停变 `fg`，字号跟外层。收起时内容默认卸载；里面有还没提交的输入（审计页的筛选、编辑器「更多」里的标识符草稿）时用 `keepMounted`，只隐藏不卸载。列表里的分组标题给 `heading`，按钮包在那一级标题里。对话流里的一行灰字（思考行、工具行、答复过的审批行、子 agent 行）不用它：它们是一组，有自己的行样式，见「工具行」。
- **工具行**（`features/session/ui/Messages.tsx` 的 `ToolFrame` / `ThinkingView` / `SubagentView`，标题在 `ToolHead.tsx`，收起的步骤在 `StepGroup.tsx`）：对话流里的工具调用、思考、子 agent 和收起的步骤都是同一种行。
  - 结构：**图标 · 动词 · 对象 · 附带信息 · 展开箭头**。整行是一个按钮（`aria-expanded`），灰字（`fg-muted`），悬停变 `fg` 并铺一层圆角的 `bg-hover`；负外边距让底色比文字两边各宽 6px，图标仍和正文左边对齐。细指针下 28px 高，粗指针 32px（和改之前一样，不变矮）。动词用界面字体，对象（命令、路径、网址、搜索词）用等宽字体；各段之间有真的空格（flex 里不占位置），读屏和复制出来的文字不粘在一起。
  - 图标：14px，放在固定宽度的槽里，对读屏隐藏。shell `SquareTerminal`、file_edit `FilePen`、file_read `FileText`、search `Search`、web `Globe`、subagent `Bot`、mcp / other `Puzzle`、思考 `Brain`、收起的步骤 `ListTree`（`ui/toolIcons.ts`，等审批的卡片用同一张表）。在跑的、后台运行中的，槽里换成转圈（带「运行中」的名字），行宽不跳。
  - 文字：shell 有说明用说明，没有就是命令本身（不带 `$ `；展开后的命令块带）；file_edit「编辑 <路径>」后面跟 `+N −N`，一次改多个文件用 `title`；file_read「读取 <路径>」；search「搜索「关键词」」，结果数和搜索范围是后面的小字；web「打开 <去掉协议的网址>」；其余是 `toolLabel`。思考：「思考中…」、「思考了 N 秒」，不到 1 秒是「思考过」，想完了没有内容的不画。
  - 路径相对会话的工作目录（信息面板「工作目录」那一项，经 `WorkDirContext` 传下来）：在里面的去掉前缀，在外面的保留绝对路径、家目录缩成 `~`，不知道工作目录就照原样；`title` 是完整路径。放不下时截掉目录、文件名完整（目录和文件名是两段，目录 `truncate`，文件名不收缩）。
  - 失败：图标和文字 `danger`，后面跟「失败」和退出码，不只靠颜色。
  - 已允许的审批并进它批准的那次调用（`features/session/approvals.ts`）：行尾一个盾牌加「已允许」/「本会话已允许」/「自动允许」，`title` 和读屏是整句（谁、选了哪项）；展开后输出上面第一行是那句话，答复附的话跟在后面。配不上的、拒绝的、问答 / 计划 / 切模式的照旧单独一行。
  - 连续步骤（`features/session/steps.ts`）：同一轮里连着的思考行和工具行（中间没有 agent 的文字、卡片或提示），结束后 4 行以上收成一行摘要「12 步 · 读取 5 · 搜索 3 · 运行 2 › 」，类别按次数从多到少，失败放最后、红字「N 个失败」；读屏读整句（「12 步：读取 5，搜索 3，运行 2」）。展开是原来的行，缩进一级、左边一条竖线（和展开的子 agent 一样）。还在进行的那一段只露出最近 3 行，较早的收在「前面还有 N 步 ›」后面，在跑的、失败的不收。子 agent 算一步，它内部的调用不算。展开状态按这一段第一行的 key 记在消息流那一层，虚拟化卸掉再装回来不丢；搜索命中落在收起的一段里时自动展开。外观设置「工具步骤：收起 / 全部显示」，全部显示就不分组。
- **卡片**：1px `border` + `surface` 底；需要强调时换 `border-warning/50`（待审批）或 `border-danger/50`。
- **待审批横幅**（手机，`ApprovalBanner`）：中性底（`bg-subtle`）、正文色字，琥珀色只用在图标和上边框（`border-warning/40`）：整条染色会和下面的输入框抢。
- **数字和图表**（Twin 页「今天」「趋势」）：数字块是底色比卡片暗一档（`bg-subtle`）、不画边框的小块：带图标的标签、大号数字（比例数字，不用 `tabular-nums`）、一条小图、一行脚注；表格和坐标里的数字才用 `tabular-nums`。对上限的用量画细进度条：轨道是同色的 `-subtle`，80% 起换 warning、用满换 danger，旁边总有「还剩 N 次」这样的文字。图是普通的 div，不引入图表库：柱子最宽 24px、顶端 4px 圆角、底端方角，分段之间留 2px 底色的缝、不画边框；网格线是实线细线（`border`）；颜色只用 token，按作用选（主角 accent-text、失败 danger、其余 `fg-subtle`），图例总在，读数放在图外的一行里（不浮在柱子上），每张图都有一张表可看全部数字。改配色或加颜色前用对比度 / 色觉校验过浅深两套底色。
- **覆盖层**：居中对话框（`Dialog`）、侧边抽屉（`Drawer`，手机上的左栏、窄屏的右栏）、底部弹层（`Sheet`，手机上的选项面板）。都基于 Radix Dialog，焦点困住、Esc 关闭——输入法正在组字时按 Esc 是取消组字，不关弹层。三种都有看得见的右上角关闭按钮（28px，粗指针上点击区 44px），键盘走到它时焦点不会落在看不见的地方。进出场有一段很短的动画（对话框淡入并从 0.97 放大、抽屉从侧边滑进、底部弹层从下面升起，遮罩淡入；时长和规则见「动效」），焦点在动画开始时就移进去，不等它播完。
- **提示**（toast，`ui/Toaster.tsx`）：屏幕顶部一个名为「通知」的区域，里面是一个列表，每条提示是一项。停留时间：普通 5 秒，出错 8 秒，带动作（比如「撤销」）的 10 秒——撤销的时限就是这 10 秒。指针停在上面、焦点在里面、页面不在前台时都暂停计时。提示从不抢焦点；焦点所在的那条消失时，焦点移到相邻那条的关闭按钮，没有相邻的就回到原来的地方。播报只读提示的文字，带动作的后面加一句「有可用的操作」、不读按钮名：支持 `document.ariaNotify` 时用它，不支持时写进两个隐藏的播报区（一般的 `polite`，出错的 `assertive`）。提示本身不是播报区。
- **无障碍**：所有可交互元素有可访问名称；状态不只靠颜色（带文字或图标，见「状态的形状」）；页面那一栏是 `<main id="main">`，`Tab` 到的第一个东西是「跳到正文」链接（平时看不见，聚焦时出现在左上角），按下去焦点进 `<main>`；一页只有一个 `<h1>`：通常是顶栏面包屑的当前页，正文里自己有 `<h1>` 的页面给 `PageHeader` 传 `heading={false}`，用标签代替面包屑的页面（Twin / 规则）给 `title`、渲染一个只给读屏的 `<h1>`；自己会滚动的框（代码块、diff、工具输出、日志）是可聚焦的具名区域（`tabIndex=0`、`role="region"`、`aria-label`），键盘能滚，焦点环画在框里面；提示（toast）的播报规则见「提示」；文字对底色 ≥ 4.5:1，控件边界、状态标记、焦点环 ≥ 3:1；焦点环是全局的 `:focus-visible`（2px `accent`，外移 2px），在会裁切 / 滚动的容器里改成画在里面（`focus-visible:-outline-offset-2`），不用 `outline-none` 去掉而不补；`prefers-contrast: more` 下 `fg-subtle` 升到 `fg-muted`、滚动条滑块用 `fg`；强制颜色模式见「颜色 token」的规则；流式输出区域不做 token 级播报，turn 结束时通过一个 `aria-live="polite"` 的隐藏区域播报一句；`prefers-reduced-motion` 下关闭脉冲 / 光标动画，覆盖层的进出场只留淡入淡出（见「动效」），转圈放慢到 6 秒一圈（停住的转圈看不出还在忙），过渡只留颜色和透明度（展开箭头的旋转、开关滑块的平移、宽高变化直接到终态，`index.css` 里一条全局规则），信息面板「Agent」卡片的扫光（`.token-sweep`）不显示，时刻反馈（「待处理」清空时 Logo 的一跳 `.moment-pop`、turn 收尾行对勾的描边 `.moment-check`）不动、直接显示终态，它们旁边的文字照常显示。
- **动效**：常驻的只有三种——状态点的缓慢脉冲、流式文本末尾的光标、加载转圈。不做页面转场。过渡（`transition-*`）只用在颜色和小幅的位移 / 旋转上（展开箭头、开关滑块），`prefers-reduced-motion` 下位移和旋转的过渡统一关掉。另有三类只在特定时刻出现的：时刻反馈、引导里的进度图 / 讲解动画、覆盖层的进出场和悬停过渡（下面三条）。
- **时刻反馈**（第四类，`index.css` 里的 `.moment-*`）：在用户每天必经的时刻给一次确认，不做装饰。规则：一次性（class 在那一刻挂上，重渲染不重播）、不超过 600ms 左右、只由用户动作或任务完成触发、不循环、只动 transform / 描边、`prefers-reduced-motion` 下关闭。旁边总有一句文字说清楚发生了什么，动效本身不承载信息。现有三处：「待处理」清空时 Logo 轻轻一跳（`.moment-pop`，约 520ms），用户看着的 turn 正常完成时收尾行的对勾描一遍（`.moment-check`，约 420ms），思考等级从下面拉到最后一档时滑块弹一下、几粒火花飞出、一道光扫过填充（`.thinking-max-*`，约 560ms；文字是滑块下面加粗的等级名。火花和扫光动了透明度和背景位置，同信息面板的 token 扫光）。提示音和震动属于同一类，是外观设置里的偏好，默认关。
- **进度图和讲解动画**（第五类，`index.css` 里的 `.cd-*`，组件 `features/onboarding/ConnectionDiagram`）：只用在引导里（配对页、零节点首页、「它是怎么保证安全的？」），说明「设备之间是怎么连上的」。规则：一张内联 SVG，不引入动画库；部件出现时各自播一次入场动画（描线、淡入、弹出、沿路径走的一个点），留在图上时不重播，不循环。配对时图由真实进度驱动，每一步至少停留一会儿、不跳步，失败立刻显示；讲解由时间线驱动，自动播一遍、停在最后一幕，每一幕都能点着跳过去，有「重播」。风格按文档插图：细线（1.25–2px），颜色只用 token，只有加密通道用 `accent`，不做辉光、点阵背景、霓虹。文字不画进 SVG（缩小后看不清，也没法翻译），标签和字幕是旁边的 HTML；图本身 `aria-hidden`，意思由旁边的文字说清楚（配对进度列表、讲解的字幕）。`prefers-reduced-motion` 下部件直接是终态，沿路径走的点和闪一下的高亮不画，配对图不追、直接显示真实阶段，讲解不自动播、直接是最后一幕。
- **进出场和悬停过渡**（第六类，`index.css` 里的 `.anim-*`）：让人看清东西从哪来、到哪去，不拖慢操作。规则：
  - 时长用 `index.css` 的三个变量，都不超过 200ms：`--dur-fast` 120ms（菜单、下拉列表、弹出框、悬停）、`--dur-base` 160ms（对话框、遮罩、提示）、`--dur-slow` 200ms（抽屉、底部弹层、桌面上浮出的左栏）。退场约为进场的 2/3（`--dur-*-exit`：80 / 100 / 140ms）；进场先快后慢（`--ease-enter`，`cubic-bezier(0.16, 1, 0.3, 1)`），退场 `ease-in`。
  - 只动 `opacity` 和 `transform`。菜单 / 下拉列表 / 弹出框淡入、从触发它的那一边移过来 4px（按 Radix 的 `data-side`），退场只淡出；对话框（命令面板、看大图也是）淡入并从 0.97 放大，退场淡出并缩到 0.98；遮罩只淡入淡出；抽屉从它那一边滑进整个宽度；底部弹层从下面升起；提示淡入并上移 8px，退场淡出。
  - 写法：`index.css` 的 `.anim-pop` / `.anim-dialog` / `.anim-overlay` / `.anim-drawer` / `.anim-sheet` / `.anim-toast`，按 `data-state`（`open` / `closed`）挂 `@keyframes anycon-*`；Radix 等 `closed` 上的 `animationend` 再把元素拿掉，提示条（自己写的）也这样。不用动画库。下拉列表（Radix Select）关的时候直接拿掉，没有退场。关掉、还在播退场的覆盖层（`data-state="closed"`）不算开着：快捷键照常生效，马上再点它的触发器能重新打开（`MenuContent` 不把按在自己触发器上的那一下当成点了外面）。
  - 悬停 / 按下：按钮、链接（左栏的行、列表行）、标签页默认带颜色过渡（`index.css` 的 base 层一条规则），时长 `--dur-fast`；组件里没写时长的 `transition-*`（`Button` 的 `transition-colors`、展开箭头的旋转、开关滑块的平移）也是 `--dur-fast`（`--default-transition-duration`）。焦点环不过渡，焦点到了立刻画出来。
  - 菜单项和下拉选项不带过渡：它们的高亮跟着方向键一格一格走，过渡会让高亮拖在按键后面。
  - 展开 / 收起的内容不做高度动画：高度动画要逐帧重排，内容长短不一时时长也不好定；只有箭头转。
  - `prefers-reduced-motion` 下覆盖层只留淡入淡出（不位移、不缩放、不滑动，时长不变），出现和消失仍有过渡、不是一下子跳出来；悬停的颜色过渡照常。

## 滚动条

- 整页 / 整栏的主滚动区（页面内容、左栏会话树、设置页）用浏览器默认宽度的滚动条，颜色跟 `color-scheme` 走：细滑块太窄，手不稳的人拖不住。
- 嵌在页面里的次要滚动区（代码块、diff、标签栏、日志框、表格、弹层里的列表）用 `.scroll-thin`：细滚动条，滑块是 `scrollbar-thumb`，轨道透明。滑块对各级底色（`bg` / `bg-subtle` / `surface` / `bg-muted`）都 ≥ 3:1——轨道透明（macOS 的浮动滚动条也不画轨道），所以只看滑块对容器底色。`prefers-contrast: more` 下滑块换成 `fg`。
- 自己会滚动的框（代码块、diff、工具输出、日志）要能用键盘滚：`tabIndex=0`、`role="region"`、`aria-label` 说明里面是什么，焦点环画在框里面（`focus-visible:-outline-offset-2`，往外画会被外层裁掉）。
- 不支持 `scrollbar-color` 的浏览器（Safari 26.2 之前）退回 `::-webkit-scrollbar`（`@supports not (scrollbar-color: auto)`）。不要给 `scrollbar-color` 加过渡（WebKit 每变一次就闪一下）。

## 响应式断点

| 宽度 | 布局 |
|---|---|
| < 768px | 单栏栈式；左栏是抽屉（顶栏菜单按钮）；会话页右栏是抽屉（顶栏「ⓘ」）；选项收进输入框左侧的「⚙」底部弹层 |
| 768–1199px | 左栏（260px，可取消固定，`⌘B`，状态记在 localStorage；取消固定后留 48px 窄条，悬停浮出）+ 主区；右栏变成右侧抽屉 |
| ≥ 1200px | 左栏 + 主区 + 右栏（320px，可收起，状态记在 localStorage） |

密度按指针类型分，不按宽度分：粗指针（触屏，包括宽屏的平板）用宽松的一套，细指针（鼠标 / 触控板，包括窄窗口的桌面浏览器）用紧凑的一套（界面文字、控件高、顶栏高、行内图标，见「字号」「间距」「组件约定」）。尺寸写成 `index.css` 里随 `@media (pointer: fine)` 变的变量（`--text-sm`、`--control-h`、`--control-h-sm`、`--control-text-sm`、`--header-h`、`--icon-inline`），类名是 `h-control` / `min-h-control` / `h-control-sm` / `h-header` / `size-icon` / `text-control-sm`，不在调用处写 `pointer-fine:`。

表里的像素是浏览器默认字号 16px 时的值。断点都用 `rem` 写：CSS 里是 Tailwind 的 `sm` / `md` / `xl`（`40rem` / `48rem` / `75rem`），JS 里的媒体查询（`useMediaQuery`）也写 `rem`（`48rem`、`75rem`、`40rem`），不写 `px`——用户调大了浏览器的默认字号时，媒体查询里的 `rem` 跟着变，`px` 不变，两边就会在不同的宽度切换布局。
