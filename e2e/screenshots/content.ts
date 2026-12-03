/**
 * 截图里出现的文字：会话的提示词、清单项、设备和账号的名字，英文和中文各一份。
 * 项目名、分支名和代码不翻译（两种语言用同一份示例 workspace）。
 */
export type Lang = 'en' | 'zh'

export interface SessionPlan {
  /** 脚本里引用这个会话用的名字，也是状态文件里的键。 */
  key: string
  project: string
  prompt: string
  /** true = 在项目目录里直接干活（预览那个会话要这样：dev server 的端口归这个会话）。 */
  local?: boolean
  /** true = 第一条等审批的请求留着不答，手机截图和「待处理」要用。必须排在最后。 */
  leavePending?: boolean
}

export interface TodoPlan {
  key: string
  title: string
  project?: string
  body?: string
  /** 距今几天到期。 */
  dueInDays?: number
  /** true = 交给 agent 去做（真的开一个会话），做完停在「等验收」。 */
  dispatch?: boolean
  /** true = 标成已完成。 */
  done?: boolean
}

/**
 * 隐私模型图（`privacy.webp`）上的文字。措辞跟 `docs/privacy*.md` 走：说 hub「看得到元数据」，
 * 并且把「Web UI 的代码由 hub 下发」画在图上，不让图读成「hub 什么都看不到」（ADR-32）。
 */
export interface PrivacyDiagram {
  devices: string
  /** CLI / SDK 旁边的说明：代码是用户自己装的。 */
  installedCode: string
  /** Web UI 旁边的说明：代码由 hub 下发。 */
  servedCode: string
  tunnel: string
  hubRole: string
  /** hub 看得到的元数据，一行一条。最后一条要写成没列完的样子：账号层信息不止设备名和账号标识。 */
  metadata: string[]
  machine: string
  history: string
  agents: string
  /** 底部那条提醒的两行：结论，和怎么办。 */
  caveat: string
  advice: string
}

export interface Content {
  /** Playwright 的 locale：界面语言跟着它走（外观设置是「自动」）。 */
  locale: string
  displayName: string
  desktopDevice: string
  phoneDevice: string
  sessions: SessionPlan[]
  todos: TodoPlan[]
  /** 终端截图里跑的那条命令的提示词（只读的问题，不触发权限请求）。 */
  cliPrompt: string
  cliProject: string
  /** 脚本拒绝白名单之外的命令时附的话（会出现在会话里）。 */
  denyMessage: string
  /**
   * 动图首图里录的那个会话。提示词里直接写出要跑的命令，agent 的第一条请求多半就围绕它，落在审批白名单里。
   */
  record: { project: string; prompt: string }
  privacy: PrivacyDiagram
}

const en: Content = {
  locale: 'en-US',
  displayName: 'Robin',
  desktopDevice: 'MacBook Pro',
  phoneDevice: 'iPhone',
  sessions: [
    {
      key: 'docs',
      project: 'docs-site',
      prompt:
        'Tighten the wording of guides/errors.md and add a 429 row for rate-limited requests.',
    },
    {
      key: 'infra',
      project: 'infra',
      prompt:
        'Bump api-gateway to 1.4.0 in production, then list what else differs between staging and production.',
    },
    {
      key: 'preview',
      project: 'storefront',
      local: true,
      prompt:
        'Start the dev server in the background and leave it running, so I can look at the landing page.',
    },
    {
      key: 'hero',
      project: 'api-gateway',
      prompt:
        'Add per-key rate limiting to POST /orders: 10 requests a minute, answer 429 with a Retry-After header. Cover it with tests and run them.',
    },
    {
      key: 'pending',
      project: 'billing-service',
      leavePending: true,
      prompt: 'The unit tests fail on main. Find out why and fix it.',
    },
  ],
  todos: [
    {
      key: 'spacing',
      title: 'Document the spacing tokens in the README',
      project: 'design-tokens',
      body: 'One table: token name, value in px, where we use it.',
      dispatch: true,
    },
    {
      key: 'cart',
      title: 'Cart badge should survive a page reload',
      project: 'storefront',
      dueInDays: 2,
    },
    {
      key: 'webhooks',
      title: 'Write the webhook signature example in Python',
      project: 'docs-site',
    },
    {
      key: 'retries',
      title: 'Payment retries: stop after the card is replaced',
      project: 'billing-service',
      dueInDays: 5,
    },
    { key: 'rotate', title: 'Rotate the staging API keys', project: 'infra' },
    { key: 'expo', title: 'Upgrade Expo before the next release', project: 'mobile-app' },
    {
      key: 'sales',
      title: 'Daily sales job: count refunds separately',
      project: 'data-pipeline',
      done: true,
    },
  ],
  cliProject: 'data-pipeline',
  cliPrompt: 'Which jobs run every night, and in what order? Keep it short.',
  denyMessage:
    'Use the Edit tool for file changes. I only approve tests, the dev server and read-only commands here.',
  record: {
    project: 'billing-service',
    prompt: '`python3 -m unittest` fails on main. Find out why and fix it.',
  },
  privacy: {
    devices: 'Your devices',
    installedCode: 'code you installed yourself',
    servedCode: 'code served by the hub',
    tunnel: 'Noise end-to-end encryption',
    hubRole: 'Routes ciphertext. Sees metadata:',
    metadata: [
      'which device talks to which',
      'when, and how many bytes',
      'device names, account identifiers and other account-level data',
    ],
    machine: 'Your machine',
    history: 'Session history is stored here, not on the hub',
    agents: 'Agents run here, as your user',
    caveat: "The Web UI's code is served by the hub: using it means trusting that hub's operator.",
    advice: 'For sensitive use, self-host the hub, or use the CLI / SDK.',
  },
}

const zh: Content = {
  locale: 'zh-CN',
  displayName: 'Robin',
  desktopDevice: 'MacBook Pro',
  phoneDevice: 'iPhone',
  sessions: [
    {
      key: 'docs',
      project: 'docs-site',
      prompt: '把 guides/errors.md 的措辞改得更简洁，再加一行 429（请求被限流）。',
    },
    {
      key: 'infra',
      project: 'infra',
      prompt:
        '把 production 里的 api-gateway 升到 1.4.0，再列出 staging 和 production 还有哪些不同。',
    },
    {
      key: 'preview',
      project: 'storefront',
      local: true,
      prompt: '在后台把 dev server 起起来并保持运行，我要看一下首页。',
    },
    {
      key: 'hero',
      project: 'api-gateway',
      prompt:
        '给 POST /orders 加上按 API key 的限流：每分钟 10 次，超了返回 429 并带 Retry-After 头。补上测试并跑一遍。',
    },
    {
      key: 'pending',
      project: 'billing-service',
      leavePending: true,
      prompt: 'main 上的单元测试挂了，查一下原因并修好。',
    },
  ],
  todos: [
    {
      key: 'spacing',
      title: '在 README 里写清楚间距 token',
      project: 'design-tokens',
      body: '一张表：token 名、px 值、用在哪里。',
      dispatch: true,
    },
    { key: 'cart', title: '购物车角标刷新后不能清零', project: 'storefront', dueInDays: 2 },
    { key: 'webhooks', title: '补一个 Python 的 webhook 验签示例', project: 'docs-site' },
    {
      key: 'retries',
      title: '支付重试：换卡之后就不要再重试了',
      project: 'billing-service',
      dueInDays: 5,
    },
    { key: 'rotate', title: '轮换 staging 的 API key', project: 'infra' },
    { key: 'expo', title: '下次发版前升级 Expo', project: 'mobile-app' },
    { key: 'sales', title: '每日销售任务：退款单独统计', project: 'data-pipeline', done: true },
  ],
  cliProject: 'data-pipeline',
  cliPrompt: '每天夜里跑哪些任务，按什么顺序？简短一点。',
  denyMessage: '改文件请用编辑工具。这里我只批准跑测试、起 dev server 和只读的查看命令。',
  record: {
    project: 'billing-service',
    prompt: 'main 上 `python3 -m unittest` 跑不过，查一下原因并修好。',
  },
  privacy: {
    devices: '你的设备',
    installedCode: '代码是你自己装的',
    servedCode: '代码由 hub 下发',
    tunnel: 'Noise 端到端加密',
    hubRole: '转发密文，看得到元数据：',
    metadata: ['哪个设备连哪个设备', '什么时候、多少字节', '设备名、账号标识这类账号信息'],
    machine: '你的机器',
    history: '会话历史存在这里，不在 hub',
    agents: 'agent 在这里以你的用户身份运行',
    caveat: 'Web UI 的代码由 hub 下发：用 Web UI 就是信任这个 hub 的运营者。',
    advice: '隐私敏感的场景请自建 hub，或者用 CLI / SDK。',
  },
}

export const CONTENT: Record<Lang, Content> = { en, zh }
