/**
 * 截图用的示例 workspace：把 `workspace/` 下的模板项目复制到目标目录，每个项目建成一个有几次提交的 git 仓库。
 *
 * 模板是一家虚构的陶瓷店（Kiln & Co.）的几个仓库，内容和 anycon 无关，只为了让截图里的项目列表、diff 和测试输出像真的。
 * `billing-service` 的最后一次提交故意带一个让单元测试失败的 bug（「修好失败的测试」那个会话用）。
 */
import { execFileSync } from 'node:child_process'
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const templates = fileURLToPath(new URL('./workspace', import.meta.url))

interface Commit {
  message: string
  /** 这次提交加入的路径（相对项目根）；最后一次提交可以省略，表示「剩下的全部」。 */
  paths?: string[]
  /** 提交之前对已有文件做的替换（造 bug 用）。 */
  edit?: { file: string; from: string; to: string }
  /** 距今多少天（提交时间；从早到晚递减）。 */
  daysAgo: number
}

/** 各项目的提交历史。键的顺序就是项目在磁盘上建出来的顺序。 */
const HISTORY: Record<string, Commit[]> = {
  'api-gateway': [
    { message: 'chore: project skeleton', paths: ['package.json', 'README.md'], daysAgo: 41 },
    {
      message: 'feat(auth): api keys from the environment',
      paths: ['src/auth.js'],
      daysAgo: 38,
    },
    {
      message: 'feat(orders): create and read orders',
      paths: ['src/orders.js', 'src/server.js'],
      daysAgo: 30,
    },
    { message: 'test: cover order totals and the http routes', daysAgo: 12 },
  ],
  storefront: [
    {
      message: 'chore: dev server without dependencies',
      paths: ['package.json', 'README.md', 'dev-server.mjs'],
      daysAgo: 27,
    },
    {
      message: 'feat: landing page and product grid',
      paths: ['public/index.html', 'public/styles.css', 'public/app.js'],
      daysAgo: 20,
    },
    { message: 'feat: autumn collection', daysAgo: 6 },
  ],
  'billing-service': [
    {
      message: 'chore: project skeleton',
      paths: ['.gitignore', 'pyproject.toml', 'README.md', 'billing/__init__.py'],
      daysAgo: 64,
    },
    {
      message: 'feat: invoices and the retry schedule',
      paths: ['billing/invoices.py', 'billing/retries.py', 'tests'],
      daysAgo: 52,
    },
    { message: 'feat: nightly statements job', daysAgo: 19 },
    {
      message: 'refactor(invoices): tidy the date math',
      edit: {
        file: 'billing/invoices.py',
        from: '(today - inv.issued_on).days > grace_days',
        to: '(inv.issued_on - today).days > grace_days',
      },
      daysAgo: 2,
    },
  ],
  'mobile-app': [
    { message: 'chore: expo project', paths: ['package.json', 'README.md'], daysAgo: 80 },
    { message: 'feat: home and cart screens', daysAgo: 33 },
  ],
  'docs-site': [
    {
      message: 'docs: getting started',
      paths: ['README.md', 'guides/getting-started.md'],
      daysAgo: 45,
    },
    { message: 'docs: errors and webhooks', daysAgo: 9 },
  ],
  infra: [
    { message: 'chore: staging stack', paths: ['README.md', 'compose/staging.yml'], daysAgo: 70 },
    { message: 'feat: production stack and the deploy script', daysAgo: 15 },
  ],
  'data-pipeline': [
    {
      message: 'feat: load orders into the warehouse',
      paths: ['README.md', 'jobs/load_orders.py'],
      daysAgo: 58,
    },
    { message: 'feat: daily sales table', daysAgo: 24 },
  ],
  'design-tokens': [
    { message: 'feat: color and spacing tokens', paths: ['README.md', 'tokens'], daysAgo: 36 },
    { message: 'feat: build css variables', daysAgo: 28 },
  ],
}

export const PROJECTS = Object.keys(HISTORY)

/** 示例仓库里的提交用的身份；daemon 的 git 也读这份配置（worktree 的合并提交要 user.name / user.email）。 */
export function writeGitConfig(file: string): void {
  writeFileSync(
    file,
    [
      '[user]',
      '\tname = Robin Park',
      '\temail = robin@example.com',
      '[init]',
      '\tdefaultBranch = main',
      '[commit]',
      '\tgpgsign = false',
      '[merge]',
      '\tff = true',
      '',
    ].join('\n'),
  )
}

function git(cwd: string, gitConfig: string, args: string[], date?: Date): void {
  const stamp = date?.toISOString()
  execFileSync('git', args, {
    cwd,
    stdio: 'pipe',
    timeout: 30_000,
    env: {
      ...process.env,
      GIT_CONFIG_GLOBAL: gitConfig,
      GIT_CONFIG_NOSYSTEM: '1',
      ...(stamp ? { GIT_AUTHOR_DATE: stamp, GIT_COMMITTER_DATE: stamp } : {}),
    },
  })
}

/** 在 `workspaceDir` 里建出全部示例项目；已经存在的项目跳过（脚本可以重复跑）。 */
export function seedWorkspace(workspaceDir: string, gitConfig: string): void {
  mkdirSync(workspaceDir, { recursive: true })
  const known = new Set(readdirSync(templates))
  for (const [project, commits] of Object.entries(HISTORY)) {
    if (!known.has(project)) throw new Error(`no template for ${project} in ${templates}`)
    const dir = join(workspaceDir, project)
    if (existsSync(dir)) continue
    cpSync(join(templates, project), dir, { recursive: true })
    git(dir, gitConfig, ['init', '-q'])
    for (const commit of commits) {
      if (commit.edit) {
        const file = join(dir, commit.edit.file)
        const text = readFileSync(file, 'utf8')
        if (!text.includes(commit.edit.from)) {
          throw new Error(`${project}/${commit.edit.file} no longer contains "${commit.edit.from}"`)
        }
        writeFileSync(file, text.replace(commit.edit.from, commit.edit.to))
      }
      git(dir, gitConfig, ['add', '--', ...(commit.paths ?? ['.'])])
      const date = new Date(Date.now() - commit.daysAgo * 86_400_000)
      git(dir, gitConfig, ['commit', '-q', '-m', commit.message], date)
    }
  }
}
