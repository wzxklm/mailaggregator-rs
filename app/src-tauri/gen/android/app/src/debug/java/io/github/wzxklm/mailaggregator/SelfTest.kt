package io.github.wzxklm.mailaggregator

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.Worker
import androidx.work.WorkerParameters
import java.io.File

/** 由 scripts/android-test.sh 触发，在没有界面的进程中运行后台任务。 */
class SelfTestReceiver : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    File(context.dataDir, "self-test").createNewFile()
    WorkManager.getInstance(context).enqueue(OneTimeWorkRequestBuilder<SelfTestWorker>().build())
  }
}

class SelfTestWorker(context: Context, params: WorkerParameters) : Worker(context, params) {
  override fun doWork(): Result {
    NativeCore.prepare(applicationContext)
    return if (NativeCore.selfCheck().isEmpty()) Result.success() else Result.failure()
  }
}
