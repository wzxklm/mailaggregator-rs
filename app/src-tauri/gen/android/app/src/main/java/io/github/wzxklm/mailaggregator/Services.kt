package io.github.wzxklm.mailaggregator

import android.app.Notification
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.os.Build
import android.os.IBinder
import android.util.Log
import androidx.core.app.ServiceCompat

/** 进入前台。系统不允许时返回 `false`，调用者应当停止服务。 */
private fun Service.enterForeground(id: Int, notification: Notification, type: Int): Boolean =
    try {
      ServiceCompat.startForeground(this, id, notification, type)
      true
    } catch (e: RuntimeException) {
      Log.w("MailAggregator", "cannot enter foreground: ${e.javaClass.simpleName}")
      false
    }

/** 实时接收：保持进程运行，让核心维持与服务器的连接。 */
class SyncService : Service() {
  private var network: ConnectivityManager.NetworkCallback? = null

  override fun onBind(intent: Intent?): IBinder? = null

  // 被系统终止后会重新创建，此时 intent 为空。
  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    val type =
        if (Build.VERSION.SDK_INT >= 34) ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE
        else if (Build.VERSION.SDK_INT >= 29) ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC else 0
    val notification = Notifier.ongoing(this, R.string.realtime_title)
    // 启动后必须先进入前台才能停止，否则系统会终止应用。因此关闭实时接收时，
    // 尚未就绪的服务由这里自行停止，而不是从外部停止。
    val ready = enterForeground(Notifier.REALTIME_ID, notification, type)
    current = this
    if (!ready || !Background.isRealtime(this)) {
      stopSelf()
      return START_NOT_STICKY
    }
    NativeCore.prepare(this)
    NativeCore.setServiceRunning(true)
    watchNetwork()
    return START_STICKY
  }

  /** 切换网络后旧连接已经失效，但系统不会主动告知，需要立即重连。 */
  private fun watchNetwork() {
    if (network != null) return
    val callback =
        object : ConnectivityManager.NetworkCallback() {
          private var last: Network? = null

          override fun onAvailable(network: Network) {
            // 注册后会立即收到当前网络，这不算变化。
            if (last != null && last != network) NativeCore.networkChanged()
            last = network
          }
        }
    getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(callback)
    network = callback
  }

  override fun onDestroy() {
    current = null
    network?.let {
      getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(it)
      NativeCore.setServiceRunning(false)
    }
    super.onDestroy()
  }

  companion object {
    /** 正在运行的服务。 */
    @Volatile
    var current: SyncService? = null
      private set
  }
}

/** 用户在浏览器中登录时短暂运行，最长约 3 分钟，与授权的超时时间相同。 */
class SignInService : Service() {
  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    val type =
        if (Build.VERSION.SDK_INT >= 34) ServiceInfo.FOREGROUND_SERVICE_TYPE_SHORT_SERVICE
        else if (Build.VERSION.SDK_INT >= 29) ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC else 0
    val notification = Notifier.ongoing(this, R.string.sign_in_title)
    if (!enterForeground(Notifier.SIGN_IN_ID, notification, type)) stopSelf()
    return START_NOT_STICKY
  }

  // 超时后不停止，系统会判定应用无响应。
  override fun onTimeout(startId: Int) = stopSelf()

  companion object {
    fun start(context: Context) {
      try {
        // 此时界面可见，可以使用普通方式启动。授权可能立即失败并停止服务，
        // 而 startForegroundService 不允许在进入前台之前停止。
        context.startService(Intent(context, SignInService::class.java))
      } catch (e: RuntimeException) {
        Log.w("MailAggregator", "cannot start sign-in service: ${e.javaClass.simpleName}")
      }
    }

    fun stop(context: Context) {
      context.stopService(Intent(context, SignInService::class.java))
    }
  }
}
