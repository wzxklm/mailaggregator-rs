package io.github.wzxklm.mailaggregator

import android.content.Context

/** Rust 核心的入口。不依赖 Activity，后台任务也可以直接使用。 */
object NativeCore {
  init {
    System.loadLibrary("mailaggregator_lib")
  }

  fun prepare(context: Context) {
    val app = context.applicationContext
    init(app, app.dataDir.absolutePath)
  }

  @JvmStatic private external fun init(context: Context, dataDir: String)

  /** 成功时返回空字符串，否则返回错误说明。会阻塞，不要在主线程调用。 */
  @JvmStatic external fun selfCheck(): String
}
