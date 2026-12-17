package io.github.wzxklm.mailaggregator

import android.os.Bundle
import androidx.activity.enableEdgeToEdge

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    // 必须早于 super.onCreate：界面启动时就会用到数据目录和密钥库。
    NativeCore.prepare(this)
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
  }
}
