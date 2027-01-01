package io.github.wzxklm.mailaggregator

import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import android.util.Log
import java.io.File

/**
 * 与 Rust 核心的双向接口。不依赖 Activity，后台任务也可以直接使用。
 * 由 Rust 调用的方法可能在任意线程执行。
 */
object NativeCore {
  private lateinit var app: Context

  init {
    System.loadLibrary("mailaggregator_lib")
  }

  @Synchronized
  fun prepare(context: Context) {
    app = context.applicationContext
    init(app, app.dataDir.absolutePath)
  }

  // ---- 由 Kotlin 调用 ----

  @JvmStatic private external fun init(context: Context, dataDir: String)

  /** 成功时返回空字符串，否则返回错误说明。会阻塞，不要在主线程调用。 */
  @JvmStatic external fun selfCheck(): String

  /** 同步全部账号并等待通知发出。会阻塞，不要在主线程调用。 */
  @JvmStatic external fun sync()

  /** 界面是否可见。可见时保持连接，且不弹出通知。 */
  @JvmStatic external fun setVisible(visible: Boolean)

  /** 实时接收服务是否在运行。 */
  @JvmStatic external fun setServiceRunning(running: Boolean)

  @JvmStatic external fun networkChanged()

  /** 用户点击了某封邮件的通知。 */
  @JvmStatic external fun openMessage(id: Long)

  /** 更新安装结束。空字符串表示成功，`cancelled` 表示用户拒绝，其余为错误说明。 */
  @JvmStatic external fun installFinished(error: String)

  // ---- 由 Rust 调用 ----

  @JvmStatic
  fun notifyMessage(id: Long, title: String, text: String) = Notifier.message(app, id, title, text)

  @JvmStatic fun notifySummary(count: Int) = Notifier.summary(app, count)

  @JvmStatic fun setRealtime(enabled: Boolean) = Background.setRealtime(app, enabled)

  /** 浏览器授权期间保持进程运行，否则系统会冻结它，收不到授权结果。 */
  @JvmStatic
  fun setSigningIn(active: Boolean) {
    if (active) SignInService.start(app) else SignInService.stop(app)
  }

  @JvmStatic fun requestNotifications() = MainActivity.withCurrent { it.requestNotifications() }

  @JvmStatic fun openBatterySettings() = MainActivity.withCurrent { it.openBatterySettings() }

  @JvmStatic fun canInstall(): Boolean = Updater.canInstall(app)

  @JvmStatic fun openInstallSettings() = MainActivity.withCurrent { it.openInstallSettings() }

  /** 把 APK 交给系统安装。成功交付时返回空字符串，否则返回错误说明。会阻塞。 */
  @JvmStatic fun installUpdate(path: String): String = Updater.install(app, File(path))

  @JvmStatic fun leave() = MainActivity.withCurrent { it.moveTaskToBack(true) }

  /** 用户所选文件的名称，`content://` 地址本身不包含它。 */
  @JvmStatic
  fun displayName(uri: String): String? =
      try {
        app.contentResolver
            .query(Uri.parse(uri), arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
            ?.use { if (it.moveToFirst()) it.getString(0) else null }
      } catch (e: RuntimeException) {
        Log.w("MailAggregator", "cannot read file name: ${e.javaClass.simpleName}")
        null
      }
}
