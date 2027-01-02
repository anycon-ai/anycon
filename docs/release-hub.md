# 发布 hub

hub 和它带的 Web UI 单独发布，不用和 `anycon`（daemon、CLI、SDK）一起发。为什么这样拆见 [ADR-95](decisions.md#adr-95-hub-和-web-ui-单独编号单独发布)。

| 改了什么 | 发什么 |
|---|---|
| 只有 Web UI（`web/`）或 hub 服务端（`crates/hub/`） | 只发 hub，按本文做 |
| 只有 daemon、CLI、SDK | 只发 `anycon`，见 [CONTRIBUTING.md](../CONTRIBUTING.md#发-anycon) |
| 两边都有 | 先发 hub，再发 `anycon` |

下面以 `2027.1.0` 为例，做的时候换成实际的版本号。

## 1. 定版本号

格式是「年.月.当月第几次」，从 0 数，月份不补零。先查上一版：

```bash
git fetch --tags
git tag -l 'hub-v*' --sort=-v:refname | head -1
```

还在同一个月，最后一位加 1；到了新的月份，或者没有输出（还没发过 hub），从 `.0` 开始。例如 1 月的两次是 `2027.1.0`、`2027.1.1`，2 月第一次是 `2027.2.0`。

## 2. 改版本和更新记录

从最新的 main 开一个分支。

1. 改 `crates/hub/Cargo.toml` 的 `version`，再跑 `cargo update --workspace`。`Cargo.lock` 里应当只有 `anycon-hub` 那一行变化。
2. 在 `CHANGELOG-hub.md` 里，把 `Unreleased` 的内容放到新的一节，上面留一个空的 `Unreleased`：

   ```markdown
   ## [Unreleased]

   ## [2027.1.0] - 2027-01-05

   ### Changed

   - …
   ```

   文件末尾的链接也要改：

   ```markdown
   [Unreleased]: https://github.com/anycon-ai/anycon/compare/hub-v2027.1.0...HEAD
   [2027.1.0]: https://github.com/anycon-ai/anycon/releases/tag/hub-v2027.1.0
   ```

3. 有下面这些情况，写在这一节的最前面：
   - **数据库迁移**。`git diff --name-only hub-v<上一版> HEAD -- crates/hub/migrations` 有输出就是有。
   - **环境变量**有增减，或者缺省值变了。
   - **提高了最低节点版本**，也就是 `crates/hub/Cargo.toml` 的 `min-node-version`。它必须是已经发布过的 `anycon` 版本，CI 会去下载它。

提交信息写 `chore(release): hub 2027.1.0`，开 PR，合进 main。

## 3. 等 CI 通过

main 上这个提交的 CI 要全绿。它会构建镜像，还会做跨版本测试：新 hub 配最低支持的节点和最新发布的节点，新节点配最新发布的 hub。

## 4. 试跑

平时可以跳过。**第一次发布，或者改过流水线、`docker/hub.Dockerfile` 之后，一定要试跑。**

```bash
gh workflow run release-hub.yml --ref main
gh run list --workflow release-hub.yml --limit 1
```

试跑只构建和自检，不发布任何东西。`plan` 任务的日志里有发布说明的全文，可以先读一遍。

## 5. 打标签

标签打在第 3 步通过 CI 的那个提交上。如果 main 之后又有新提交，把 `origin/main` 换成那个提交。

```bash
git fetch origin
git tag hub-v2027.1.0 origin/main
git push origin hub-v2027.1.0
```

推上去之后，流水线 [`release-hub.yml`](../.github/workflows/release-hub.yml) 依次做完这些事，按以往的耗时估计要 8 分钟左右：

1. 核对标签、版本号和更新记录，生成发布说明。
2. 构建 amd64 和 arm64 的镜像，并启动起来自检。
3. 打镜像标签 `2027.1.0` 和 `latest`。
4. 建 GitHub Release。

版本号带 `-` 的（如 `2027.1.0-rc.1`）是预发布，不会动 `latest`。

## 6. 核对

```bash
gh run list --workflow release-hub.yml --limit 1     # 成功
gh release view hub-v2027.1.0                        # 说明没问题
gh release view --json tagName --jq .tagName         # 仍然是 v 开头的 anycon 版本
docker buildx imagetools inspect ghcr.io/anycon-ai/hub:2027.1.0    # amd64 和 arm64 都在
```

第三条最要紧。安装命令都从仓库的 latest Release 下载，hub 一旦成了 latest，谁都装不了 `anycon`。流水线最后也会检查这一条。真出现了，用 `gh release edit v<anycon 最新版> --latest` 改回来。

## 7. 升级公共 hub

由公共 hub 的部署做，不在这个仓库里。要注意：

- 这一版有数据库迁移的话，升级之前先备份。
- 升级之后，`curl -fsS https://hub.anycon.ai/healthz` 返回的 `version` 应当是新版本。
- **不要把 hub 的版本号写进 `https://anycon.ai/releases.json`。** 那个文件只管 `anycon`。`2027.1.0` 比 `0.6.8` 大，写进去之后，所有节点都会提示升级到一个不存在的版本。

## 8. 更新示例

不用每版都改，提高了最低节点版本或有安全修复时一定要改。

- 两份 README 里的镜像示例（`ghcr.io/anycon-ai/hub:<版本>`）。
- 官网（[anycon-ai/website](https://github.com/anycon-ai/website)）：首页的自建命令取 `src/release.ts` 的 `hubRelease`，它和 `anycon` 的 `release` 是两个变量；`src/docs/` 里的自建和升级两页、教程里的 `docker run` 命令是直接写的版本号，中英文都要改。合并之后还要部署，官网不会自动上线。

## 出了问题

| 情况 | 怎么办 |
|---|---|
| `plan` 失败：标签、版本号或更新记录对不上 | 什么都还没发布。删掉标签，改好合进 main，再打同一个标签 |
| 镜像构建或自检失败 | 镜像标签和 Release 都还没动。偶发错误就重跑失败的任务；代码有问题就删掉标签，修好再打 |
| 镜像已经发出去，建 Release 失败 | 重跑失败的任务。Release 已经存在时只更新说明 |
| 发布之后发现有问题 | 修好之后发下一个号，不要改动或重用已经发布的版本号。公共 hub 可以先换回上一版镜像；这一版有数据库迁移的话，还要恢复升级之前的备份（[deploy.md § 6](deploy.md#6-升级)） |

```bash
gh run rerun <运行 id> --failed                   # 重跑失败的任务
git push origin :refs/tags/hub-v2027.1.0          # 删掉远端的标签
git tag -d hub-v2027.1.0                          # 删掉本地的标签
```

**不要重跑旧版本的流水线。** 它会把镜像标签 `latest` 指回旧版本。

## 第一次发布

只做一次：

1. 除了 `release-hub.yml`，把 `release.yml` 也试跑一遍：`gh workflow run release.yml --ref main`。它去掉了构建镜像的部分，要确认剩下的还能走完。
2. 第 2 步查数据库迁移时，「上一版」用 `v0.6.8`。
3. 发布之后改公共 hub 的部署手册和脚本，把「升级 hub」和「更新 `releases.json`」分成两件事（已完成）。
