# Markdown 图床

Winc 代码插件。把剪贴板里的图片上传到 GitHub 仓库，并在当前 Markdown 文档中插入远程链接。

普通 `Cmd+V` 仍然走 Winc 自带的本地存图。这个插件用右键菜单或 `Cmd+Shift+U` 触发。

## 功能

- 读取本机剪贴板中的截图，或剪贴板里的图片文件
- 使用 GitHub Token 把图片上传到指定仓库和分支
- 在光标处插入 `![image](https://cdn.jsdelivr.net/gh/...)`
- 除 Token 外，其余设置都可以留空，留空时使用默认值

插件进程以当前用户身份运行，会读取剪贴板并访问 GitHub。请只在信任这份源码时开启。

## 环境要求

1. macOS
2. Winc 0.4.0 或更高版本
3. 一个已初始化的 GitHub 仓库，建议公开
4. 一个能写入该仓库 Contents 的 Token

当前只支持 macOS。插件自带编译好的程序，不需要安装 Python。Windows 和 Linux 暂不兼容。

Fine-grained token 需要该仓库的 **Contents: Read and write**。Classic token 需要 `repo` 权限。

私有仓库的 raw / jsDelivr 链接通常不能直接给别人看图。

## 安装

### 从 GitHub 安装

1. 打开 Winc 的「设置 → 模块」，确认「插件」已开启
2. 打开「设置 → 插件 → 添加插件」
3. 选择从 Git URL 安装，填入：

```text
https://github.com/xee2211/images
```

4. 如果提示选择插件，选 `winc-image-host`
5. 开启插件，并批准这些权限：
   - 启动插件自带的程序
   - 读写本机可访问的文件
6. 打开插件设置，填写 **GitHub Token**

### 从本地目录安装

1. 打开「设置 → 插件 → 添加插件 → 加载开发插件」
2. 选择本目录 `image-host`，或仓库中的 `winc-image-host`
3. 开启插件并批准权限
4. 填写 GitHub Token

## 设置

只有 **GitHub Token** 必须填写。Token 由 Winc 写入系统钥匙串，不要写进普通配置文件。

其余项可以留空，留空时使用默认值：

| 设置 | 默认值 | 说明 |
| --- | --- | --- |
| GitHub 用户或组织 | `xee2211` | 图片仓库所属账号 |
| 仓库名 | `images` | 用来存放图片的仓库 |
| 分支 | `Picture` | 上传到的分支 |
| 仓库内目录 | `img/doc` | 图片在仓库中的目录 |
| 链接形式 | `jsdelivr` | 也可改成 GitHub Raw |

上传成功后，默认插入类似下面的链接：

```md
![image](https://cdn.jsdelivr.net/gh/xee2211/images@Picture/img/doc/20261230-085000-a1b2c3.png)
```

## 使用

1. 打开一个 Markdown 文件，把光标放到要插入图片的位置
2. 截图，或复制一张图片
3. 用下面任一方式上传：
   - 在编辑区右键，选择「上传剪贴板图片」
   - 按 `Cmd+Shift+U`
4. 上传成功后，文档中会出现远程图片链接

一次撤销可以去掉刚插入的链接。

普通 `Cmd+V` 不会走这个插件，仍由 Winc 把图片保存到本地。

## 常见问题

**提示请先打开 Markdown 文档**  
确认当前标签是 `.md` 或 `.markdown` 文件。

**提示没有读取当前文档的权限**  
到插件设置中允许文件访问。这个插件需要读取当前正在编辑的 Markdown。

**提示请填写 GitHub Token**  
到「设置 → 插件 → 已安装 → Markdown 图床」填写 Token。请在 Winc 里自己保存，不要从其他工具预先写入钥匙串，否则 macOS 可能弹出钥匙串授权窗口。

**提示 Token 无效或没有写入权限**  
检查 Token 是否过期，以及是否有该仓库的 Contents 写权限。

**提示剪贴板里没有图片**  
先截图，或在访达中复制一张图片文件，再执行上传。

**上传成功但图片暂时打不开**  
jsDelivr 可能有短暂缓存。可以稍等再刷新，或把链接形式改成 GitHub Raw。

**修改了程序但行为没变**  
在插件菜单中选择重新启动进程。只改 `plugin.json` 或语言文件时，Winc 会自动重新读取。

## 开发

本机编译优先使用 ServBay 的 Rust：

```sh
/Applications/ServBay/bin/cargo build --release
mkdir -p .winc-bin
cp target/release/winc-image-host .winc-bin/winc-image-host
chmod +x .winc-bin/winc-image-host
winc plugin check .
```
