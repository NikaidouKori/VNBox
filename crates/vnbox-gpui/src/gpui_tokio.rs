//! GPUI 与 Tokio 运行时之间的桥接：在 Tokio 线程池上执行 `vnbox-core` 的异步任务，并以 GPUI `Task` 的形式等待结果。

use std::future::Future;
use std::pin::Pin;

use gpui::{App, AppContext, Global, ReadGlobal, Task};
use tokio::runtime::{Handle, Runtime};
use tokio::sync::mpsc::UnboundedSender;
use vnbox_core::error::CoreResult;

struct GlobalTokio(Runtime);

impl Global for GlobalTokio {}

/// 初始化全局 Tokio 运行时（2 个工作线程，避免与 GPUI 线程池争抢资源）。
pub fn init(cx: &mut App) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("Failed to initialize Tokio runtime");
    cx.set_global(GlobalTokio(runtime));
}

/// 在作用域退出时中止 Tokio 任务（除非任务已正常完成）。
struct AbortOnDrop(Option<tokio::task::AbortHandle>);

impl AbortOnDrop {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.abort();
        }
    }
}

type WriteJob = Pin<Box<dyn Future<Output = ()> + Send>>;

/// 串行写入队列句柄，见 [`Tokio::ordered_writer`]。
#[derive(Clone)]
pub struct OrderedWriter(UnboundedSender<WriteJob>);

impl OrderedWriter {
    pub fn push<T: Send + 'static>(
        &self,
        what: &'static str,
        f: impl Future<Output = CoreResult<T>> + Send + 'static,
    ) {
        let _ = self.0.send(Box::pin(async move {
            if let Err(err) = f.await {
                eprintln!("{what}失败：{}", err.as_str());
            }
        }));
    }

    /// 与 [`Self::push`] 一样按提交顺序串行执行，但可等待任务结果。
    pub fn run<T: Send + 'static>(
        &self,
        f: impl Future<Output = CoreResult<T>> + Send + 'static,
    ) -> impl Future<Output = Result<T, String>> + Send + 'static {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = self.0.send(Box::pin(async move {
            let _ = tx.send(f.await.map_err(|err| err.into_message()));
        }));
        async move { rx.await.unwrap_or_else(|_| Err("写入队列已关闭".into())) }
    }
}

pub struct Tokio;

impl Tokio {
    pub fn handle(cx: &App) -> Handle {
        GlobalTokio::global(cx).0.handle().clone()
    }

    /// 在 Tokio 线程池上执行 `vnbox-core` 任务，并将核心错误与任务异常统一拍平为面向用户的字符串。
    /// 返回的 `Task` 被丢弃时会中止 Tokio 任务。
    pub fn run<C, Fut, T>(cx: &C, f: Fut) -> Task<Result<T, String>>
    where
        C: AppContext,
        Fut: Future<Output = CoreResult<T>> + Send + 'static,
        T: Send + 'static,
    {
        cx.read_global(|tokio: &GlobalTokio, cx| {
            let join = tokio.0.spawn(f);
            let mut guard = AbortOnDrop(Some(join.abort_handle()));
            cx.background_spawn(async move {
                let result = join.await;
                guard.disarm();
                match result {
                    Ok(inner) => inner.map_err(|err| err.into_message()),
                    Err(err) => Err(format!("后台任务异常：{err}")),
                }
            })
        })
    }

    /// 在 Tokio 线程池上执行任意异步任务；返回的 `Task` 被丢弃时会中止 Tokio 任务。
    pub fn spawn<C, Fut, T>(cx: &C, f: Fut) -> Task<Result<T, String>>
    where
        C: AppContext,
        Fut: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        cx.read_global(|tokio: &GlobalTokio, cx| {
            let join = tokio.0.spawn(f);
            let mut guard = AbortOnDrop(Some(join.abort_handle()));
            cx.background_spawn(async move {
                let result = join.await;
                guard.disarm();
                result.map_err(|err| format!("后台任务异常：{err}"))
            })
        })
    }

    /// 在 Tokio 阻塞线程池上执行同步任务（文件 IO / 子进程 / 图像解码等）。
    pub fn run_blocking<C, F, T>(cx: &C, f: F) -> Task<Result<T, String>>
    where
        C: AppContext,
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        cx.read_global(|tokio: &GlobalTokio, cx| {
            let join = tokio.0.spawn_blocking(f);
            cx.background_spawn(async move {
                join.await.map_err(|err| format!("后台任务异常：{err}"))
            })
        })
    }

    /// 创建一个按提交顺序串行落库的写入队列（整对象覆盖型配置必须保证「最后一次写入生效」）。
    /// 所有 [`OrderedWriter`] 句柄被丢弃后，队列会先写完剩余任务再退出。
    pub fn ordered_writer(cx: &App) -> OrderedWriter {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<WriteJob>();
        Self::handle(cx).spawn(async move {
            while let Some(job) = rx.recv().await {
                job.await;
            }
        });
        OrderedWriter(tx)
    }

    /// 发射后不管的持久化任务（乐观更新后的落库）；失败时仅记录日志。
    pub fn detach<T: Send + 'static>(
        cx: &App,
        what: &'static str,
        f: impl Future<Output = CoreResult<T>> + Send + 'static,
    ) {
        GlobalTokio::global(cx).0.spawn(async move {
            if let Err(err) = f.await {
                eprintln!("{what}失败：{}", err.as_str());
            }
        });
    }
}
