package io.github.wzxklm.mailaggregator

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.util.Log
import androidx.work.Constraints
import androidx.work.Data
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.Worker
import androidx.work.WorkerParameters
import java.io.File

/** 由 scripts/android-test.sh 触发，在没有界面的进程中运行后台任务。 */
class SelfTestReceiver : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    val work = WorkManager.getInstance(context)
    val online = Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build()
    when (intent.getStringExtra("step")) {
      // 界面不显示自检页面，而是正常运行。
      "account" -> {
        File(context.dataDir, "self-test").delete()
        val server = Data.Builder().putString("server", intent.getStringExtra("server")).build()
        work.enqueue(
            OneTimeWorkRequestBuilder<AddAccountWorker>()
                .setInputData(server)
                .setConstraints(online)
                .build())
      }
      "realtime" -> Background.setRealtime(context, intent.getBooleanExtra("on", false))
      // 安装放在私有目录中的 APK，与应用内更新的最后一步相同。
      "install" ->
          work.enqueue(OneTimeWorkRequestBuilder<InstallWorker>().build())
      "sync" ->
          work.enqueue(OneTimeWorkRequestBuilder<SyncWorker>().setConstraints(online).build())
      else -> {
        File(context.dataDir, "self-test").createNewFile()
        work.enqueue(OneTimeWorkRequestBuilder<SelfTestWorker>().build())
      }
    }
  }
}

class SelfTestWorker(context: Context, params: WorkerParameters) : Worker(context, params) {
  override fun doWork(): Result {
    NativeCore.prepare(applicationContext)
    return if (NativeCore.selfCheck().isEmpty()) Result.success() else Result.failure()
  }
}

class AddAccountWorker(context: Context, params: WorkerParameters) : Worker(context, params) {
  override fun doWork(): Result {
    NativeCore.prepare(applicationContext)
    DebugCore.addAccount(inputData.getString("server") ?: return Result.failure())
    return Result.success()
  }
}

class InstallWorker(context: Context, params: WorkerParameters) : Worker(context, params) {
  override fun doWork(): Result {
    NativeCore.prepare(applicationContext)
    val error = NativeCore.installUpdate(File(applicationContext.dataDir, "test.apk").path)
    Log.i("MailAggregator", "install submitted $error")
    return if (error.isEmpty()) Result.success() else Result.failure()
  }
}

object DebugCore {
  /** 格式为 `主机:IMAP 端口:SMTP 端口:用户:密码`，使用明文连接。 */
  @JvmStatic external fun addAccount(server: String)
}
