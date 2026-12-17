package io.github.wzxklm.mailaggregator

import android.Manifest
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import androidx.activity.enableEdgeToEdge
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import java.lang.ref.WeakReference

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    // 必须早于 super.onCreate：界面启动时就会用到数据目录和密钥库。
    NativeCore.prepare(this)
    current = WeakReference(this)
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    // 由原生层避开状态栏、刘海和输入法，不依赖各版本 WebView 对安全区域的支持。
    ViewCompat.setOnApplyWindowInsetsListener(findViewById(android.R.id.content)) { view, insets ->
      val bars =
          insets.getInsets(
              WindowInsetsCompat.Type.systemBars() or
                  WindowInsetsCompat.Type.displayCutout() or
                  WindowInsetsCompat.Type.ime())
      view.setPadding(bars.left, bars.top, bars.right, bars.bottom)
      WindowInsetsCompat.CONSUMED
    }
    Background.schedule(this)
    Background.startIfEnabled(this)
    // 旋转屏幕等重建会再次收到原来的 Intent，不能重复处理。
    if (savedInstanceState == null) handle(intent)
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    handle(intent)
  }

  override fun onStart() {
    super.onStart()
    NativeCore.setVisible(true)
  }

  override fun onStop() {
    NativeCore.setVisible(false)
    super.onStop()
  }

  private fun handle(intent: Intent) {
    // 从最近任务返回时，系统会再次给出当初的 Intent。
    if (intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0) return
    val id = intent.getLongExtra(Notifier.MESSAGE, 0)
    if (id != 0L) NativeCore.openMessage(id)
  }

  fun requestNotifications() {
    val permission = Manifest.permission.POST_NOTIFICATIONS
    if (Build.VERSION.SDK_INT >= 33 &&
        ContextCompat.checkSelfPermission(this, permission) != PackageManager.PERMISSION_GRANTED) {
      requestPermissions(arrayOf(permission)) {}
    }
  }

  fun openBatterySettings() {
    try {
      startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))
    } catch (_: ActivityNotFoundException) {
      startActivity(Intent(Settings.ACTION_SETTINGS))
    }
  }

  companion object {
    private var current = WeakReference<MainActivity>(null)

    /** 在主线程对当前界面执行操作，没有界面时忽略。 */
    fun withCurrent(action: (MainActivity) -> Unit) {
      val activity = current.get() ?: return
      activity.runOnUiThread { if (!activity.isDestroyed) action(activity) }
    }
  }
}
