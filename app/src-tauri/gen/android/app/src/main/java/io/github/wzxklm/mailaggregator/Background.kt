package io.github.wzxklm.mailaggregator

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.util.Log
import androidx.core.content.ContextCompat
import androidx.core.content.edit
import androidx.work.Constraints
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.NetworkType
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.Worker
import androidx.work.WorkerParameters
import java.util.concurrent.TimeUnit

/**
 * 后台接收邮件的两种方式：系统约每 15 分钟安排一次同步；用户开启实时接收后，
 * 另由前台服务保持连接。实时模式下定时同步仍然保留，用于兜底。
 */
object Background {
  private const val REALTIME = "realtime"

  // 开机和定时任务需要在不启动核心的情况下读取此设置，因此单独保存一份。
  private fun preferences(context: Context) =
      context.getSharedPreferences("background", Context.MODE_PRIVATE)

  fun isRealtime(context: Context) = preferences(context).getBoolean(REALTIME, false)

  fun setRealtime(context: Context, enabled: Boolean) {
    preferences(context).edit(commit = true) { putBoolean(REALTIME, enabled) }
    if (enabled) startIfEnabled(context) else SyncService.current?.stopSelf()
  }

  fun startIfEnabled(context: Context) {
    if (!isRealtime(context)) return
    try {
      ContextCompat.startForegroundService(context, Intent(context, SyncService::class.java))
    } catch (e: RuntimeException) {
      // Android 12 起多数情况下不能从后台启动服务，等用户下次打开应用。
      Log.w("MailAggregator", "cannot start service: ${e.javaClass.simpleName}")
    }
  }

  fun schedule(context: Context) {
    val request =
        PeriodicWorkRequestBuilder<SyncWorker>(15, TimeUnit.MINUTES)
            .setInitialDelay(15, TimeUnit.MINUTES)
            .setConstraints(
                Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
            .build()
    WorkManager.getInstance(context)
        .enqueueUniquePeriodicWork("sync", ExistingPeriodicWorkPolicy.KEEP, request)
  }
}

class SyncWorker(context: Context, params: WorkerParameters) : Worker(context, params) {
  override fun doWork(): Result {
    NativeCore.prepare(applicationContext)
    Background.startIfEnabled(applicationContext)
    NativeCore.sync()
    // 失败的账号等下一个周期再试，不额外耗电。
    return Result.success()
  }
}

/** 开机或更新应用后恢复实时接收。 */
class StartupReceiver : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    when (intent.action) {
      Intent.ACTION_BOOT_COMPLETED -> Background.startIfEnabled(context)
      Intent.ACTION_MY_PACKAGE_REPLACED -> {
        Background.startIfEnabled(context)
        Updater.onReplaced(context)
      }
    }
  }
}
