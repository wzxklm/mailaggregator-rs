package io.github.wzxklm.mailaggregator

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.os.Build
import android.util.Log
import androidx.core.app.PendingIntentCompat
import androidx.core.content.IntentCompat
import androidx.core.content.edit
import java.io.File
import java.io.IOException

/** 安装应用自身的更新。下载和校验由 Rust 完成，签名证书由系统核对。 */
object Updater {
  private const val INSTALLING = "installing"

  private fun preferences(context: Context) =
      context.getSharedPreferences("update", Context.MODE_PRIVATE)

  /** Android 7 只有全局设置，由系统的安装界面检查。 */
  fun canInstall(context: Context): Boolean =
      Build.VERSION.SDK_INT < 26 || context.packageManager.canRequestPackageInstalls()

  /** 把 APK 交给系统，结果由 [InstallReceiver] 接收。返回错误说明，空字符串表示成功。 */
  fun install(context: Context, apk: File): String {
    val installer = context.packageManager.packageInstaller
    return try {
      // 上一次没有完成的安装不会再有结果。
      for (old in installer.mySessions) abandon(installer, old.sessionId)
      val params =
          PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL).apply {
            setAppPackageName(context.packageName)
            setSize(apk.length())
          }
      val id = installer.createSession(params)
      try {
        installer.openSession(id).use { session ->
          session.openWrite("update", 0, apk.length()).use { output ->
            apk.inputStream().use { it.copyTo(output) }
            session.fsync(output)
          }
          preferences(context).edit(commit = true) { putBoolean(INSTALLING, true) }
          session.commit(result(context, id).intentSender)
        }
      } catch (e: Exception) {
        abandon(installer, id)
        throw e
      }
      ""
    } catch (e: IOException) {
      describe(e)
    } catch (e: RuntimeException) {
      describe(e)
    }
  }

  private fun abandon(installer: PackageInstaller, id: Int) {
    try {
      installer.abandonSession(id)
    } catch (e: RuntimeException) {
      Log.w("MailAggregator", "cannot abandon session: ${e.javaClass.simpleName}")
    }
  }

  /** 系统会向其中写入安装状态，因此必须可变，并且只能发给本应用的接收器。 */
  private fun result(context: Context, id: Int): PendingIntent =
      PendingIntentCompat.getBroadcast(
          context,
          id,
          Intent(context, InstallReceiver::class.java),
          PendingIntent.FLAG_UPDATE_CURRENT,
          true)!!

  private fun describe(e: Exception) = "${e.javaClass.simpleName}: ${e.message}"

  /** 安装没有完成。 */
  fun failed(context: Context) = preferences(context).edit { remove(INSTALLING) }

  /** 新版本已经装好。安装时应用会退出，而且系统不会重新打开它。 */
  fun onReplaced(context: Context) {
    if (!preferences(context).getBoolean(INSTALLING, false)) return
    failed(context)
    Notifier.update(context, R.string.update_done)
  }
}

/** 接收系统的安装状态。 */
class InstallReceiver : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    val status =
        intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)
    val message = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE).orEmpty()
    Log.i("MailAggregator", "install status $status $message")
    when (status) {
      PackageInstaller.STATUS_PENDING_USER_ACTION -> confirm(context, intent)
      PackageInstaller.STATUS_SUCCESS -> NativeCore.installFinished("")
      else -> {
        Updater.failed(context)
        // 安全检查未通过时也是 ABORTED，只有这种说明才表示用户拒绝。
        val refused =
            status == PackageInstaller.STATUS_FAILURE_ABORTED &&
                message.startsWith("INSTALL_FAILED_ABORTED")
        NativeCore.installFinished(if (refused) "cancelled" else "$status $message".trim())
      }
    }
  }

  private fun confirm(context: Context, intent: Intent) {
    val open = IntentCompat.getParcelableExtra(intent, Intent.EXTRA_INTENT, Intent::class.java)
    if (open == null) {
      NativeCore.installFinished("no confirmation screen")
      return
    }
    open.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    if (MainActivity.isVisible) context.startActivity(open)
    else Notifier.update(context, R.string.update_confirm, open)
  }
}
