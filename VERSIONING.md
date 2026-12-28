# 版本号和发布

AZP Launcher 遵循[语义化版本 2.0.0](https://semver.org/lang/zh-CN/)。这里说明它在本项目里的具体含义：版本号长什么样、什么时候加哪一位、哪些地方必须一致，以及怎样发布。

## 版本号的形式

| 阶段 | 形式 | 例子 |
| --- | --- | --- |
| 测试版：第一个稳定版之前的所有版本 | `0.MINOR.PATCH-beta` | `0.3.0-beta` |
| 稳定版的候选版 | `MAJOR.MINOR.PATCH-rc.N` | `1.0.0-rc.1` |
| 稳定版 | `MAJOR.MINOR.PATCH` | `1.0.0` |

不使用其他形式：没有第四位数字，数字后面不带字母，也没有构建信息。

## 加哪一位

由这个版本在 `CHANGELOG.md` 里的标题决定。

| 这个版本有 | 加 | 其余 |
| --- | --- | --- |
| 只有**修复**或**安全** | `PATCH` + 1 | |
| **新增**、**变更**、**弃用**或**移除**里的任何一条 | `MINOR` + 1 | `PATCH` 归 0 |
| `1.0.0` 之后，用户已有的东西没有保留下来（设置、已安装游戏的记录） | `MAJOR` + 1 | `MINOR` 和 `PATCH` 归 0 |

- 测试阶段 `MAJOR` 一直是 `0`。测试版如果有东西没有保留下来，算 `MINOR`，并在更新记录的第一句说明。
- `1.0.0` 是第一个稳定版。README 的「已知限制」清空，或确认可以就这样接受时发布。
- 候选版从 `-rc.1` 开始，依次是 `-rc.2` 等。稳定版就是最后一个候选版换上自己的版本号重新构建，没有其他改动。
- 有问题的版本不撤回，也不用同一个版本号重新发布。修复放在下一个 `PATCH`。

## 先后顺序

按语义化版本排序：先把 `MAJOR`、`MINOR`、`PATCH` 当作数字比较；三位都相同时，带后缀的排在不带后缀的前面。

```
0.3.0-beta < 0.3.1-beta < 0.4.0-beta < 0.10.0-beta < 1.0.0-rc.1 < 1.0.0-rc.2 < 1.0.0 < 1.0.1
```

启动器自己的比较在 `src/version.rs`，它的测试包含这一行。

## 预发布版给谁

带后缀的版本（`-beta`、`-rc.N`）是预发布版：

- 它的 GitHub release 会标为 pre-release；
- 自更新只把它提供给本身就是预发布版的启动器。稳定版只会收到稳定版，预发布版会收到最新的那个，不论哪种。

## 分支

| 分支 | 内容 |
| --- | --- |
| `develop` | 日常开发。每次推送都会检查、测试和构建（`ci.yml`） |
| `main` | 只放已发布的版本，从 `develop` 快进过来，不直接提交 |
| `update` | 签名的更新清单，由发布流程（`release.yml`）自动写入，不要手动修改 |

## 必须一致的地方

一个版本对应 `main` 上的一个提交、一个标签和一个 GitHub release。

| 哪里 | 内容 |
| --- | --- |
| `Cargo.toml` | `version = "0.3.0-beta"` |
| `CHANGELOG.md` | 一节 `## [0.3.0-beta] - 2026-12-28`，以及文件末尾对应的链接 |
| 标签 | `v0.3.0-beta` |
| GitHub release | 以标签命名，正文就是更新记录里的那一节 |

版本号不符合上面的形式，或更新记录里没有对应的一节，测试就不会通过；标签和 `Cargo.toml` 不一致，或标签不在 `main` 上，发布流程会拒绝。所以不符合本页的版本发布不出去。

## 发布一个版本

1. 在 `develop` 上改好 `Cargo.toml` 的版本号，把 `CHANGELOG.md` 里 `Unreleased` 的内容移到新的一节并加上链接，运行 `cargo test --release`（同时更新 `Cargo.lock`），提交为 `Version 0.3.0-beta`，推送，等 CI 通过。
2. 让 `main` 快进到这个提交，打标签，两个一起推送：

   ```powershell
   git switch main
   git merge --ff-only develop
   git tag v0.3.0-beta
   git push origin main v0.3.0-beta
   git switch develop
   ```

3. `release.yml` 会构建、测试并发布 `azp.exe`，再更新 `update` 分支上的清单。中途失败可以在 Actions 页面重新运行，已经发布的文件不会被替换。

## 更新清单的签名密钥

只需要做一次：

```powershell
azp new-update-key --key <仓库之外的私钥文件>
```

公钥会写进 `update-key.pub`，要提交；私钥文件的内容放进 GitHub 仓库的 Actions secret `UPDATE_SIGNING_KEY`，并另外妥善保存一份。私钥丢失后，已经装好的启动器不会再接受新的清单，只能从 GitHub 的发布列表得知更新。私钥不能提交到仓库。

没有密钥时也能发布，只是没有清单：启动器只查询 GitHub 自己的发布列表，连不上 GitHub 的网络里收不到更新。
