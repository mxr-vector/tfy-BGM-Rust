//! CosyVoice3 的 Lourdle/CosyVoice 运行时、Python 3.11 环境与独立 CPU 推理进程。

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::models::{COSYVOICE_FILES, verify_sha256};
use super::{Progress, models, script, wave};

const SAMPLE_RATE: u32 = 24_000;
const LOAD_TIMEOUT: Duration = Duration::from_secs(600);
const ENV_CHECK_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const SETUP_COMMAND_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const SETUP_STALL_TIMEOUT: Duration = Duration::from_secs(180);
const GENERATE_TIMEOUT: Duration = Duration::from_secs(300);
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const STDERR_LIMIT: usize = 16 * 1024;
const FRAME_LIMIT: usize = 16 * 1024;
const FRAME_PREFIX: &[u8] = b"TFY_COSYVOICE ";
const RUNTIME_COMMIT: &str = "24c9212";
const UV_VERSION: &str = "0.9.26";
const PYTHON_VERSION: &str = "3.11";
const PYTHON_VERSION_PROBE: &str = "import sys; assert sys.version_info[:2] == (3, 11)";
const PYTHON_DEPENDENCY_PROBE: &str = "import importlib.util, sys; assert sys.version_info[:2] == (3, 11) and all(importlib.util.find_spec(name) is not None for name in ('numpy', 'onnxruntime', 'torch'))";
const ALIYUN_PYPI_INDEX: &str = "https://mirrors.aliyun.com/pypi/simple";
const ALIYUN_PYPI_PACKAGES: &str = "https://mirrors.aliyun.com/pypi/packages/";
const PYPI_PACKAGES_PREFIX: &str = "https://files.pythonhosted.org/packages/";

const PYTHON_WORKER: &str = include_str!("cosyvoice_worker.py");

const COSYVOICE_COMMON_PACKAGES: &[&str] = &[
    "setuptools==80.9.0",
    "numpy==1.26.4",
    "transformers==4.51.3",
    "modelscope==1.20.0",
    "HyperPyYAML==1.2.3",
    "openai-whisper==20250625",
    "soundfile==0.12.1",
    "librosa==0.10.2",
    "conformer==0.3.2",
    "diffusers==0.29.0",
    "x-transformers==2.11.24",
    "hydra-core==1.3.2",
    "lightning==2.2.4",
    "rich==13.7.1",
    "gdown==5.1.0",
    "matplotlib==3.7.5",
    "wget==3.2",
    "pyarrow==18.1.0",
    "pyworld==0.3.5",
    "inflect",
    "pydantic",
];

fn cache_dir(models_root: &Path) -> PathBuf {
    models_root.join(models::DIR).join(".cosyvoice-cache")
}

fn runtime_home(cache: &Path) -> PathBuf {
    cache.join(format!("runtime/Lourdle-CosyVoice-{RUNTIME_COMMIT}"))
}

fn runtime_python(cache: &Path) -> PathBuf {
    let binary = if cfg!(windows) {
        "Scripts/python.exe"
    } else {
        "bin/python3"
    };
    cache.join("venv").join(binary)
}

fn marker_file(cache: &Path) -> PathBuf {
    cache.join("ready")
}

fn code_ready(home: &Path) -> bool {
    home.join("cosyvoice/cli/cosyvoice.py").is_file()
        && home
            .join("third_party/Matcha-TTS/matcha/utils/audio.py")
            .is_file()
}

pub fn runtime_ready(models_root: &Path) -> bool {
    let cache = cache_dir(models_root);
    let home = runtime_home(&cache);
    code_ready(&home)
        && cache.join("venv/pyvenv.cfg").is_file()
        && runtime_python(&cache).is_file()
        && fs::read_to_string(marker_file(&cache)).is_ok_and(|value| value.trim() == RUNTIME_COMMIT)
}

#[derive(Debug, PartialEq, Eq)]
struct UvArtifact {
    url: &'static str,
    sha256: &'static str,
    executable: &'static str,
}

fn target_environment() -> &'static str {
    #[cfg(target_env = "musl")]
    {
        "musl"
    }
    #[cfg(target_env = "gnu")]
    {
        "gnu"
    }
    #[cfg(target_env = "msvc")]
    {
        "msvc"
    }
    #[cfg(not(any(target_env = "musl", target_env = "gnu", target_env = "msvc")))]
    {
        "none"
    }
}

fn uv_artifact(os: &str, arch: &str, environment: &str) -> Option<UvArtifact> {
    match (os, arch, environment) {
        ("windows", "x86_64", _) => Some(UvArtifact {
            url: "https://files.pythonhosted.org/packages/07/5d/eb80c6eff2a9f7d5cf35ec84fda323b74aa0054145db28baf72d35a7a301/uv-0.9.26-py3-none-win_amd64.whl",
            sha256: "0315fc321f5644b12118f9928086513363ed9b29d74d99f1539fda1b6b5478ab",
            executable: "uv.exe",
        }),
        ("windows", "aarch64", _) => Some(UvArtifact {
            url: "https://files.pythonhosted.org/packages/ed/9d/3b2631931649b1783f5024796ca8ad2b42a01a829b9ce1202d973cc7bce5/uv-0.9.26-py3-none-win_arm64.whl",
            sha256: "344ff38749b6cd7b7dfdfb382536f168cafe917ae3a5aa78b7a63746ba2a905b",
            executable: "uv.exe",
        }),
        ("macos", "x86_64", _) => Some(UvArtifact {
            url: "https://files.pythonhosted.org/packages/a5/8b/68ac5825a615a8697e324f52ac0b92feb47a0ec36a63759c5f2931f0c3a0/uv-0.9.26-py3-none-macosx_10_12_x86_64.whl",
            sha256: "b815e3b26eeed00e00f831343daba7a9d99c1506883c189453bb4d215f54faac",
            executable: "uv",
        }),
        ("macos", "aarch64", _) => Some(UvArtifact {
            url: "https://files.pythonhosted.org/packages/0d/a2/664a338aefe009f6e38e47455ee2f64a21da7ad431dbcaf8b45d8b1a2b7a/uv-0.9.26-py3-none-macosx_11_0_arm64.whl",
            sha256: "1b012e6c4dfe767f818cbb6f47d02c207c9b0c82fee69a5de6d26ffb26a3ef3c",
            executable: "uv",
        }),
        ("linux", "x86_64", "gnu") => Some(UvArtifact {
            url: "https://files.pythonhosted.org/packages/38/16/a07593a040fe6403c36f3b0a99b309f295cbfe19a1074dbadb671d5d4ef7/uv-0.9.26-py3-none-manylinux_2_17_x86_64.manylinux2014_x86_64.whl",
            sha256: "b7e89798bd3df7dcc4b2b4ac4e2fc11d6b3ff4fe7d764aa3012d664c635e2922",
            executable: "uv",
        }),
        ("linux", "x86_64", "musl") => Some(UvArtifact {
            url: "https://files.pythonhosted.org/packages/6b/e2/be683e30262f2cf02dcb41b6c32910a6939517d50ec45f502614d239feb7/uv-0.9.26-py3-none-musllinux_1_1_x86_64.whl",
            sha256: "25278f9298aa4dade38241a93d036739b0c87278dcfad1ec1f57e803536bfc49",
            executable: "uv",
        }),
        ("linux", "aarch64", "gnu" | "musl") => Some(UvArtifact {
            url: "https://files.pythonhosted.org/packages/ba/3d/b8186a7dec1346ca4630c674b760517d28bffa813a01965f4b57596bacf3/uv-0.9.26-py3-none-manylinux_2_17_aarch64.manylinux2014_aarch64.musllinux_1_1_aarch64.whl",
            sha256: "ea296b700d7c4c27acdfd23ffaef2b0ecdd0aa1b58d942c62ee87df3b30f06ac",
            executable: "uv",
        }),
        _ => None,
    }
}

fn aliyun_package_url(url: &str) -> Option<String> {
    url.strip_prefix(PYPI_PACKAGES_PREFIX)
        .map(|rest| format!("{ALIYUN_PYPI_PACKAGES}{rest}"))
}

fn managed_uv_path(cache: &Path, executable: &str) -> PathBuf {
    let platform = format!(
        "{}-{}-{}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        target_environment()
    );
    cache
        .join("uv")
        .join(format!("uv-{UV_VERSION}-{platform}"))
        .join(executable)
}

fn uv_path() -> Option<PathBuf> {
    let shell_paths = env::var_os("PATH");
    let local = dirs::home_dir().map(|directory| directory.join(".local/bin/uv"));
    [
        PathBuf::from("/opt/homebrew/bin/uv"),
        PathBuf::from("/usr/local/bin/uv"),
    ]
    .into_iter()
    .chain(local)
    .chain(
        shell_paths
            .as_ref()
            .into_iter()
            .flat_map(env::split_paths)
            .map(|path| path.join("uv")),
    )
    .find(|path| path.is_absolute() && path.is_file())
}

fn download_managed_uv(
    cache: &Path,
    artifact: &UvArtifact,
    progress: &Progress,
) -> Result<PathBuf, String> {
    let dest = managed_uv_path(cache, artifact.executable);
    if dest.is_file() {
        return Ok(dest);
    }
    let parent = dest.parent().ok_or("uv 安装目录无效")?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let staging = tempfile::tempdir_in(parent).map_err(|error| error.to_string())?;
    let wheel = staging.path().join("uv.whl");

    progress.set(format!("正在下载托管运行工具 uv {UV_VERSION}…"));
    let mut urls = vec![artifact.url.to_owned()];
    if let Some(mirror) = aliyun_package_url(artifact.url) {
        urls.push(mirror);
    }
    let mut last_error = String::new();
    let mut downloaded = false;
    for url in &urls {
        progress.ensure_running()?;
        let _ = fs::remove_file(&wheel);
        match models::download(url, &wheel, progress) {
            Ok(()) => {
                let actual_len = fs::metadata(&wheel).map_or(0, |meta| meta.len());
                match verify_sha256(&wheel, artifact.sha256, actual_len) {
                    Ok(()) => {
                        downloaded = true;
                        break;
                    }
                    Err(error) => last_error = format!("uv 校验失败：{error}"),
                }
            }
            Err(error) => last_error = error,
        }
        progress.set(format!("正在尝试备用镜像下载 uv {UV_VERSION}…"));
    }
    if !downloaded {
        return Err(last_error);
    }

    let entry = format!("uv-{UV_VERSION}.data/scripts/{}", artifact.executable);
    let extract_dir = staging.path().join("extract");
    fs::create_dir_all(&extract_dir).map_err(|error| error.to_string())?;
    let extracted_bin = if cfg!(target_os = "linux") {
        let mut unzip = Command::new("unzip");
        unzip
            .args(["-j", "-o"])
            .arg(&wheel)
            .arg(&entry)
            .arg("-d")
            .arg(&extract_dir);
        models::run(unzip, None, 0, 0, progress, Duration::from_secs(60))?;
        extract_dir.join(artifact.executable)
    } else {
        let tar_bin = if cfg!(windows) {
            "tar.exe"
        } else {
            "/usr/bin/tar"
        };
        let mut tar = Command::new(tar_bin);
        tar.arg("-xf")
            .arg(&wheel)
            .arg("-C")
            .arg(&extract_dir)
            .arg(&entry);
        models::run(tar, None, 0, 0, progress, Duration::from_secs(60))?;
        extract_dir.join(&entry)
    };
    if !extracted_bin.is_file() {
        return Err("uv 安装包中缺少可执行文件".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&extracted_bin, fs::Permissions::from_mode(0o755))
            .map_err(|error| error.to_string())?;
    }
    if dest.exists() {
        let _ = fs::remove_file(&dest);
    }
    fs::rename(&extracted_bin, &dest).map_err(|error| error.to_string())?;
    Ok(dest)
}

fn ensure_uv(cache: &Path, progress: &Progress) -> Result<PathBuf, String> {
    if let Some(override_path) = env::var_os("TFY_COSYVOICE_UV")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    {
        if override_path.is_absolute() && override_path.is_file() {
            return Ok(override_path);
        }
        return Err("TFY_COSYVOICE_UV 须指向存在的 uv 绝对路径".into());
    }
    if let Some(artifact) = uv_artifact(
        std::env::consts::OS,
        std::env::consts::ARCH,
        target_environment(),
    ) {
        match download_managed_uv(cache, &artifact, progress) {
            Ok(path) => return Ok(path),
            Err(error) => {
                progress.ensure_running()?;
                if let Some(system_uv) = uv_path() {
                    return Ok(system_uv);
                }
                return Err(format!("无法自动准备 uv {UV_VERSION}：{error}"));
            }
        }
    }
    uv_path().ok_or_else(|| "找不到 uv。请安装 uv（如 brew install uv）后重试环境准备".into())
}

fn prepare_code(home: &Path, progress: &Progress) -> Result<(), String> {
    let root = home.parent().ok_or("CosyVoice 运行目录无效")?;
    fs::create_dir_all(root).map_err(|error| error.to_string())?;
    if home.exists() {
        fs::remove_dir_all(home).map_err(|error| format!("无法清理旧运行代码：{error}"))?;
    }
    let staging = tempfile::tempdir_in(root).map_err(|error| error.to_string())?;
    let sources = [
        (
            "CosyVoice",
            "https://codeload.github.com/Lourdle/CosyVoice/tar.gz/24c9212eb54e832af4d9b03bcd9157d88acbf6db",
            "f2dbab21a5b539e56cc7de226ef1ed344d649fe3dff769d247970ac21e4394fb",
            1_484_017u64,
            staging.path().join("CosyVoice-root"),
        ),
        (
            "Matcha-TTS",
            "https://codeload.github.com/shivammehta25/Matcha-TTS/tar.gz/dd9105b34bf2be2230f4aa1e4769fb586a3c824e",
            "59c43afae79110e4057eaa43f45b5558b556435da8fc85eab83f0c819ba3358d",
            694_198u64,
            staging.path().join("CosyVoice-root/third_party/Matcha-TTS"),
        ),
    ];
    for (name, url, hash, _, destination_root) in sources {
        progress.ensure_running()?;
        progress.set(format!("正在下载 {name} 运行代码…"));
        let archive = staging.path().join(format!("{name}.tar.gz"));
        models::download(url, &archive, progress)?;
        let actual_len = fs::metadata(&archive).map_or(0, |meta| meta.len());
        verify_sha256(&archive, hash, actual_len)
            .map_err(|error| format!("{name} 运行代码校验失败：{error}"))?;
        progress.set(format!("正在解压 {name} 运行代码…"));
        let extract = staging.path().join(name);
        fs::create_dir_all(&extract).map_err(|error| error.to_string())?;
        let mut tar = Command::new("/usr/bin/tar");
        tar.arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(&extract)
            .args(["--no-same-owner", "--no-same-permissions"]);
        models::run(tar, None, 0, 0, progress, Duration::from_secs(120))?;
        let top = fs::read_dir(&extract)
            .map_err(|error| error.to_string())?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| path.is_dir())
            .ok_or_else(|| format!("{name} 压缩包内容无效"))?;
        if destination_root.exists() {
            fs::remove_dir_all(&destination_root).map_err(|error| error.to_string())?;
        }
        fs::create_dir_all(destination_root.parent().unwrap())
            .map_err(|error| error.to_string())?;
        fs::rename(top, &destination_root).map_err(|error| error.to_string())?;
    }
    let staged_home = staging.path().join("CosyVoice-root");
    if !code_ready(&staged_home) {
        return Err("CosyVoice 运行代码缺少必需文件".into());
    }
    fs::rename(&staged_home, home).map_err(|error| format!("无法保存 CosyVoice 运行代码：{error}"))
}

fn ensure_build_tools() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let has_dev_dir = Command::new("/usr/bin/xcode-select")
            .arg("-p")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if !has_dev_dir || !Path::new("/usr/bin/c++").is_file() {
            return Err(
                "安装 CosyVoice3 音频依赖（pyworld）需要 Apple Command Line Tools。请打开“终端”运行 xcode-select --install，安装完成后点击重试。"
                    .into(),
            );
        }
    }
    Ok(())
}

fn cleanup_stale_builds(uv_cache: &Path) {
    let builds = uv_cache.join("builds-v0");
    let Ok(entries) = fs::read_dir(builds) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(".tmp") {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            let _ = fs::remove_dir_all(path);
        } else {
            let _ = fs::remove_file(path);
        }
    }
}

fn has_custom_pypi_index() -> bool {
    ["UV_INDEX_URL", "UV_DEFAULT_INDEX"]
        .into_iter()
        .any(|key| env::var_os(key).is_some_and(|value| !value.is_empty()))
}

#[derive(Default)]
struct UvInstallProgress {
    total: u64,
    completed: u64,
}

impl UvInstallProgress {
    fn handle_line(&mut self, line: &str, progress: &Progress) {
        let trimmed = line.trim();
        if trimmed.starts_with("Using Python ") {
            progress.set("正在解析 CosyVoice3 依赖列表…");
            return;
        }
        if let Some(rest) = trimmed.strip_prefix("Resolved ") {
            if let Some(count) = rest
                .split_whitespace()
                .next()
                .and_then(|token| token.parse::<u64>().ok())
                .filter(|&count| count > 0)
            {
                self.total = count;
                self.completed = 0;
                progress.set_download(
                    format!("已解析 {count} 个依赖，正在准备下载与安装…"),
                    0,
                    count,
                );
            }
            return;
        }
        if let Some(rest) = trimmed.strip_prefix("Downloading ") {
            let pkg = rest.split_whitespace().next().unwrap_or("依赖包");
            progress.set_download(
                format!("正在下载 CosyVoice3 依赖：{pkg}"),
                self.completed,
                self.total,
            );
            return;
        }
        if let Some(rest) = trimmed.strip_prefix("Downloaded ") {
            let pkg = rest.split_whitespace().next().unwrap_or("依赖包");
            self.completed = self.completed.saturating_add(1).min(self.total.max(1));
            progress.set_download(format!("已下载依赖：{pkg}"), self.completed, self.total);
            return;
        }
        if let Some(rest) = trimmed.strip_prefix("Building ") {
            let pkg = rest.split_whitespace().next().unwrap_or("依赖包");
            progress.set_download(
                format!("正在编译 CosyVoice3 依赖：{pkg}（首次约需 1 分钟）…"),
                self.completed,
                self.total,
            );
            return;
        }
        if let Some(rest) = trimmed.strip_prefix("Built ") {
            let pkg = rest.split_whitespace().next().unwrap_or("依赖包");
            self.completed = self.completed.saturating_add(1).min(self.total.max(1));
            progress.set_download(format!("已编译依赖：{pkg}"), self.completed, self.total);
            return;
        }
        if trimmed.starts_with("Prepared ") {
            let total = self.total.max(1);
            progress.set_download("依赖已准备完成，正在写入 Python 环境…", total, total);
            return;
        }
        if trimmed.starts_with("Installed ") {
            let total = self.total.max(1);
            progress.set_download("依赖安装完成，正在检查运行环境…", total, total);
        }
    }
}

fn install_python_deps(
    uv: &Path,
    python: &Path,
    uv_cache: &Path,
    index_url: Option<&str>,
    progress: &Progress,
) -> Result<(), String> {
    cleanup_stale_builds(uv_cache);
    let mut install = bgm_core::process::command(uv);
    install.args(["pip", "install", "--python"]).arg(python);
    if let Some(index) = index_url {
        install.args(["--default-index", index]);
    }
    install
        .args(["torch==2.3.1", "torchaudio==2.3.1", "onnxruntime==1.23.2"])
        .args(COSYVOICE_COMMON_PACKAGES)
        .env("UV_CACHE_DIR", uv_cache)
        .env("UV_CONCURRENT_BUILDS", "1")
        .env("UV_HTTP_TIMEOUT", "60")
        .env("UV_HTTP_RETRIES", "5");

    let mut parser = UvInstallProgress::default();
    models::run_with_activity(
        install,
        None,
        0,
        0,
        progress,
        SETUP_COMMAND_TIMEOUT,
        Some(SETUP_STALL_TIMEOUT),
        |line| parser.handle_line(line, progress),
    )
}

pub fn prepare_runtime(
    models_root: &Path,
    model_dir: Option<&Path>,
    progress: &Progress,
) -> Result<(), String> {
    progress.ensure_running()?;
    let cache = cache_dir(models_root);
    fs::create_dir_all(&cache).map_err(|error| error.to_string())?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(cache.join(".runtime.lock"))
        .map_err(|error| error.to_string())?;
    lock.try_lock()
        .map_err(|_| "有另一个实例正在准备 CosyVoice3 环境")?;
    match fs::remove_file(marker_file(&cache)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("无法更新 CosyVoice3 环境状态：{error}")),
    }

    let home = runtime_home(&cache);
    if !code_ready(&home) {
        prepare_code(&home, progress)?;
    }

    ensure_build_tools()?;
    let uv = ensure_uv(&cache, progress)?;
    let python = runtime_python(&cache);
    prepare_python(&uv, &cache, progress, true)?;
    let uv_cache = cache.join("uv-cache");

    progress.set("正在解析 CosyVoice3 CPU 推理依赖…");
    let install_result = if has_custom_pypi_index() {
        install_python_deps(&uv, &python, &uv_cache, None, progress)
    } else {
        match install_python_deps(&uv, &python, &uv_cache, None, progress) {
            Ok(()) => Ok(()),
            Err(_primary_error) => {
                progress.ensure_running()?;
                progress.set("默认 PyPI 源连接异常，正在切换阿里云镜像重试…");
                install_python_deps(&uv, &python, &uv_cache, Some(ALIYUN_PYPI_INDEX), progress)
                    .map_err(|mirror_error| format!("已尝试默认源与国内镜像，{mirror_error}"))
            }
        }
    };
    install_result.map_err(|error| format!("安装 CosyVoice3 CPU 依赖失败：{error}"))?;

    if let Some(model) = model_dir.filter(|dir| super::Model::CosyVoice3.check(dir).is_ok()) {
        progress.set("正在验证 CosyVoice3 环境及 ONNX 模型…");
        let mut self_test = worker_command(&python, &home, model, &cache);
        self_test.arg("--self-test");
        models::run_with_activity(
            self_test,
            None,
            0,
            0,
            progress,
            ENV_CHECK_TIMEOUT,
            Some(Duration::from_secs(300)),
            |line| {
                if let Some(msg) = line.strip_prefix("[cosyvoice]") {
                    let msg = msg.trim();
                    if !msg.is_empty() {
                        progress.set(format!("正在验证 CosyVoice3：{msg}"));
                    }
                }
            },
        )
        .map_err(|error| format!("CosyVoice3 环境自检失败：{error}"))?;
    } else {
        progress.set("正在验证 CosyVoice3 Python 依赖…");
        let mut inspect = bgm_core::process::command(&python);
        inspect
            .args([
                "-u",
                "-c",
                "import torch, torchaudio, onnxruntime, numpy, transformers, hyperpyyaml, soundfile, librosa, scipy; assert 'CPUExecutionProvider' in onnxruntime.get_available_providers()",
            ])
            .env("PYTHONPATH", home.join("third_party/Matcha-TTS"))
            .env("PYTHONUTF8", "1");
        models::run(inspect, None, 0, 0, progress, Duration::from_secs(120))?;
    }

    progress.ensure_running()?;
    fs::write(marker_file(&cache), format!("{RUNTIME_COMMIT}\n"))
        .map_err(|error| error.to_string())?;
    Ok(())
}

fn prepare_python(
    uv: &Path,
    cache: &Path,
    progress: &Progress,
    allow_download: bool,
) -> Result<(), String> {
    let python = runtime_python(cache);
    let venv = cache.join("venv");
    let uv_cache = cache.join("uv-cache");
    let managed = cache.join("python");
    progress.set("正在检查 Python 3.11 虚拟环境…");
    if venv.join("pyvenv.cfg").is_file()
        && python.is_file()
        && python_probe(&python, PYTHON_VERSION_PROBE, progress).is_ok()
    {
        return Ok(());
    }
    progress.ensure_running()?;

    let create = |managed_only: bool| {
        let mut command = bgm_core::process::command(uv);
        command
            .args([
                "venv",
                "--clear",
                "--python",
                PYTHON_VERSION,
                "--no-python-downloads",
            ])
            .arg(&venv)
            .env("UV_CACHE_DIR", &uv_cache)
            .env("UV_PYTHON_INSTALL_DIR", &managed);
        if managed_only {
            command.arg("--managed-python");
        }
        models::run(command, None, 0, 0, progress, Duration::from_secs(120))
    };
    progress.set("正在创建 Python 3.11 虚拟环境…");
    if let Err(first_error) = create(false) {
        progress.ensure_running()?;
        if !allow_download {
            return Err(first_error);
        }
        progress.set("正在下载 Python 3.11 运行环境…");
        let mut install = bgm_core::process::command(uv);
        install
            .args(["python", "install", PYTHON_VERSION, "--no-bin"])
            .env("UV_PYTHON_INSTALL_DIR", &managed)
            .env("UV_CACHE_DIR", &uv_cache)
            .env("UV_HTTP_TIMEOUT", "60");
        models::run_with_activity(
            install,
            None,
            0,
            0,
            progress,
            SETUP_COMMAND_TIMEOUT,
            Some(SETUP_STALL_TIMEOUT),
            |line| {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    progress.set(format!("正在下载 Python 3.11：{trimmed}"));
                }
            },
        )?;
        progress.set("正在创建托管 Python 3.11 虚拟环境…");
        create(true)?;
    }
    python_probe(&python, PYTHON_VERSION_PROBE, progress)
        .map_err(|error| format!("Python 3.11 虚拟环境无法启动：{error}"))
}

fn python_probe(python: &Path, code: &str, progress: &Progress) -> Result<(), String> {
    let mut command = bgm_core::process::command(python);
    command.args(["-I", "-c", code]);
    models::run(command, None, 0, 0, progress, Duration::from_secs(15))
}

fn worker_command(python: &Path, home: &Path, model: &Path, cache: &Path) -> Command {
    let mut command = bgm_core::process::command(python);
    command
        .args(["-u", "-c", PYTHON_WORKER])
        .arg(home)
        .arg(model)
        .env("HF_HUB_OFFLINE", "1")
        .env("MODELSCOPE_OFFLINE", "1")
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONPATH", home.join("third_party/Matcha-TTS"))
        .env("MODELSCOPE_CACHE", cache.join("modelscope"))
        .env("TFY_COSYVOICE_USE_CUDA", "0")
        .env("CUDA_VISIBLE_DEVICES", "")
        .env("TFY_COSYVOICE_MANAGED_CUDA", "0");
    command
}

#[derive(Serialize)]
struct GenerateRequest<'a> {
    text: &'a str,
    prompt_text: &'a str,
    prompt_path: &'a Path,
    output_path: &'a Path,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Reply {
    Ready { sample_rate: u32 },
    Generated,
    Error { message: String },
}

pub struct Engine {
    child: Option<Child>,
    requests: Option<SyncSender<Vec<u8>>>,
    replies: Receiver<Result<Reply, String>>,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
}

impl Engine {
    pub fn load(models_root: &Path, model_dir: &Path, progress: &Progress) -> Result<Self, String> {
        progress.ensure_running()?;
        let model =
            std::path::absolute(model_dir).map_err(|_| "CosyVoice3 模型路径无效".to_owned())?;
        for file in COSYVOICE_FILES {
            progress.ensure_running()?;
            let path = model.join(file.path);
            if !fs::metadata(&path).is_ok_and(|meta| meta.is_file() && meta.len() > 0) {
                return Err(format!("CosyVoice3 模型文件缺失或为空：{}", path.display()));
            }
        }
        let cache = cache_dir(models_root);
        let python = runtime_python(&cache);
        progress.set("正在检查 CosyVoice3 Python 运行环境…");
        if !runtime_ready(models_root)
            || python_probe(&python, PYTHON_DEPENDENCY_PROBE, progress).is_err()
        {
            progress.ensure_running()?;
            prepare_runtime(models_root, Some(&model), progress)?;
        }
        progress.ensure_running()?;
        progress.set("正在启动 CosyVoice3 CPU 推理进程…");
        let home = runtime_home(&cache);
        let mut engine = Self::spawn(&python, &home, &model, &cache)?;
        let reply = engine.wait_for_reply(LOAD_TIMEOUT, progress);
        match reply {
            Ok(Reply::Ready {
                sample_rate: SAMPLE_RATE,
            }) => Ok(engine),
            Ok(Reply::Ready { sample_rate }) => {
                engine.stop();
                Err(format!(
                    "CosyVoice3 模型采样率应为 24000 Hz，实际为 {sample_rate} Hz"
                ))
            }
            Ok(Reply::Error { message }) => {
                engine.stop();
                Err(format!("CosyVoice3 加载失败：{message}"))
            }
            Ok(Reply::Generated) => {
                engine.stop();
                Err("CosyVoice3 Python 进程返回了无效的启动响应".into())
            }
            Err(error) => {
                let tail = engine.stderr_string();
                engine.stop();
                if tail.is_empty() {
                    Err(error)
                } else {
                    Err(format!("{error}：{tail}"))
                }
            }
        }
    }

    pub fn sample_rate(&self) -> u32 {
        SAMPLE_RATE
    }

    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.as_mut().map(Child::try_wait), Some(Ok(None)))
    }

    pub fn generate(
        &mut self,
        text: &str,
        prompt_text: &str,
        prompt_path: &Path,
        output_path: &Path,
        progress: &Progress,
    ) -> Result<Vec<f32>, String> {
        if let Err(error) = progress.ensure_running() {
            self.stop();
            return Err(error);
        }
        let prompt_path =
            std::path::absolute(prompt_path).map_err(|_| "参考音频路径无效".to_owned())?;
        let output_path =
            std::path::absolute(output_path).map_err(|_| "语音输出路径无效".to_owned())?;
        let mut line = serde_json::to_vec(&GenerateRequest {
            text,
            prompt_text,
            prompt_path: &prompt_path,
            output_path: &output_path,
        })
        .map_err(|error| error.to_string())?;
        line.push(b'\n');
        self.requests
            .as_ref()
            .ok_or("CosyVoice3 Python 进程已关闭")?
            .try_send(line)
            .map_err(|_| "无法向 CosyVoice3 Python 进程提交请求".to_owned())?;
        match self.wait_for_reply(GENERATE_TIMEOUT, progress)? {
            Reply::Generated => {}
            Reply::Error { message } => return Err(format!("CosyVoice3 合成失败：{message}")),
            Reply::Ready { .. } => {
                return Err("CosyVoice3 Python 进程返回了无效的推理响应".into());
            }
        }
        let max_frames = SAMPLE_RATE as usize * script::MAX_SECONDS as usize;
        let samples = wave::read_generated(&output_path, SAMPLE_RATE, max_frames)?;
        if !samples.iter().all(|sample| sample.is_finite()) {
            return Err("CosyVoice3 未生成有效音频采样".into());
        }
        Ok(samples)
    }

    fn spawn(python: &Path, home: &Path, model: &Path, cache: &Path) -> Result<Self, String> {
        let mut command = worker_command(python, home, model, cache);
        models::reset_child_signals(&mut command);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|error| {
            format!(
                "无法启动 CosyVoice3 Python 推理进程（{}）：{error}",
                python.display()
            )
        })?;
        let stdin = child.stdin.take().ok_or("missing stdin")?;
        let stdout = child.stdout.take().ok_or("missing stdout")?;
        let stderr = child.stderr.take().ok_or("missing stderr")?;

        let (req_tx, req_rx) = mpsc::sync_channel::<Vec<u8>>(4);
        thread::Builder::new()
            .name("cosyvoice-stdin".into())
            .spawn(move || {
                let mut stdin = stdin;
                for line in req_rx {
                    if stdin.write_all(&line).is_err() || stdin.flush().is_err() {
                        break;
                    }
                }
            })
            .map_err(|error| error.to_string())?;

        let (rep_tx, rep_rx) = mpsc::channel();
        thread::Builder::new()
            .name("cosyvoice-stdout".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    let read = read_bounded_line(&mut reader, &mut buf, FRAME_LIMIT);
                    match read {
                        Ok(0) => break,
                        Ok(_) => {
                            let line = buf
                                .strip_suffix(b"\n")
                                .unwrap_or(&buf)
                                .strip_suffix(b"\r")
                                .unwrap_or(&buf);
                            if let Some(json) = line.strip_prefix(FRAME_PREFIX) {
                                let reply = serde_json::from_slice::<Reply>(json)
                                    .map_err(|error| format!("CosyVoice3 响应解析失败：{error}"));
                                if rep_tx.send(reply).is_err() {
                                    break;
                                }
                            }
                        }
                        Err(error) => {
                            let _ = rep_tx.send(Err(error));
                            break;
                        }
                    }
                }
            })
            .map_err(|error| error.to_string())?;

        let stderr_tail = Arc::new(Mutex::new(Vec::new()));
        let tail_sink = stderr_tail.clone();
        thread::Builder::new()
            .name("cosyvoice-stderr".into())
            .spawn(move || {
                let mut stderr = stderr;
                let mut chunk = [0u8; 4096];
                while let Ok(n) = stderr.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut buf) = tail_sink.lock() {
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.len() > STDERR_LIMIT {
                            let excess = buf.len() - STDERR_LIMIT;
                            buf.drain(..excess);
                        }
                    }
                }
            })
            .map_err(|error| error.to_string())?;

        Ok(Self {
            child: Some(child),
            requests: Some(req_tx),
            replies: rep_rx,
            stderr_tail,
        })
    }

    fn wait_for_reply(&mut self, timeout: Duration, progress: &Progress) -> Result<Reply, String> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Err(error) = progress.ensure_running() {
                self.stop();
                return Err(error);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.stop();
                return Err("CosyVoice3 推理超时".into());
            }
            match self.replies.recv_timeout(remaining.min(POLL_INTERVAL)) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Timeout) => {
                    if !self.is_alive() {
                        return Err("CosyVoice3 Python 进程已意外退出".into());
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("CosyVoice3 Python 进程已关闭输出".into());
                }
            }
        }
    }

    fn stderr_string(&self) -> String {
        self.stderr_tail
            .lock()
            .map(|buf| String::from_utf8_lossy(&buf).trim().to_owned())
            .unwrap_or_default()
    }

    fn stop(&mut self) {
        self.requests.take();
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

fn read_bounded_line(
    reader: &mut impl BufRead,
    buf: &mut Vec<u8>,
    limit: usize,
) -> Result<usize, String> {
    let mut total = 0;
    loop {
        let available = reader.fill_buf().map_err(|error| error.to_string())?;
        if available.is_empty() {
            return Ok(total);
        }
        let newline = available.iter().position(|&b| b == b'\n');
        let take = newline.map_or(available.len(), |pos| pos + 1);
        if total + take > limit {
            return Err("CosyVoice3 协议帧超过长度上限".into());
        }
        buf.extend_from_slice(&available[..take]);
        reader.consume(take);
        total += take;
        if newline.is_some() {
            return Ok(total);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::*;

    #[test]
    #[ignore = "requires UV 0.9.26 and a local Python 3.11; set TFY_TEST_UV"]
    fn uv_recreates_invalid_venv_and_reuses_healthy_interpreter() {
        let uv = PathBuf::from(env::var_os("TFY_TEST_UV").expect("TFY_TEST_UV"));
        let temp = tempfile::tempdir().unwrap();
        let venv = temp.path().join("venv");
        fs::create_dir(&venv).unwrap();
        fs::write(venv.join("leftover"), b"broken environment").unwrap();
        let progress = Progress::default();

        prepare_python(&uv, temp.path(), &progress, false).unwrap();
        assert!(!venv.join("leftover").exists());
        let python = runtime_python(temp.path());
        python_probe(&python, PYTHON_VERSION_PROBE, &progress).unwrap();

        fs::write(venv.join("keep"), b"healthy environment").unwrap();
        prepare_python(
            &temp.path().join("absent-uv"),
            temp.path(),
            &progress,
            false,
        )
        .unwrap();
        assert_eq!(fs::read(venv.join("keep")).unwrap(), b"healthy environment");
        assert!(python_probe(&python, PYTHON_DEPENDENCY_PROBE, &progress).is_err());
    }

    #[test]
    fn uv_artifacts_and_mirror_urls_cover_supported_platforms() {
        let mac_arm = uv_artifact("macos", "aarch64", "none").unwrap();
        assert_eq!(mac_arm.executable, "uv");
        assert!(mac_arm.url.contains("macosx_11_0_arm64.whl"));
        let mirror = aliyun_package_url(mac_arm.url).unwrap();
        assert!(mirror.starts_with(ALIYUN_PYPI_PACKAGES));
        assert!(mirror.ends_with("macosx_11_0_arm64.whl"));

        let win_x64 = uv_artifact("windows", "x86_64", "msvc").unwrap();
        assert_eq!(win_x64.executable, "uv.exe");
        assert!(uv_artifact("linux", "x86_64", "gnu").is_some());
    }

    #[test]
    fn uv_install_progress_tracks_phases_and_counts() {
        let progress = Progress::default();
        let mut parser = UvInstallProgress::default();

        parser.handle_line("Resolved 109 packages in 1.2s", &progress);
        assert_eq!(progress.total.load(Ordering::Relaxed), 109);
        assert_eq!(progress.received.load(Ordering::Relaxed), 0);

        parser.handle_line("Downloading torch (71.2MiB)", &progress);
        assert!(progress.text().contains("torch"));

        parser.handle_line("Downloaded torch", &progress);
        assert_eq!(progress.received.load(Ordering::Relaxed), 1);
        assert_eq!(progress.total.load(Ordering::Relaxed), 109);

        parser.handle_line("   Building pyworld==0.3.5", &progress);
        assert!(progress.text().contains("编译") && progress.text().contains("pyworld==0.3.5"));

        parser.handle_line("      Built pyworld==0.3.5", &progress);
        assert_eq!(progress.received.load(Ordering::Relaxed), 2);

        parser.handle_line("Prepared 109 packages in 9.25s", &progress);
        assert_eq!(progress.received.load(Ordering::Relaxed), 109);
    }

    #[test]
    fn cleanup_stale_builds_only_removes_temp_dirs() {
        let temp = tempfile::tempdir().unwrap();
        let uv_cache = temp.path();
        let builds = uv_cache.join("builds-v0");
        let wheels = uv_cache.join("wheels-v8");
        fs::create_dir_all(builds.join(".tmpabc")).unwrap();
        fs::create_dir_all(builds.join("keepdir")).unwrap();
        fs::create_dir_all(&wheels).unwrap();
        fs::write(wheels.join("marker.txt"), b"ok").unwrap();

        cleanup_stale_builds(uv_cache);
        assert!(!builds.join(".tmpabc").exists());
        assert!(builds.join("keepdir").is_dir());
        assert!(wheels.join("marker.txt").is_file());
    }
}
