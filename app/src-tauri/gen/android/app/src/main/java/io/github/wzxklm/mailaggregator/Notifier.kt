package io.github.wzxklm.mailaggregator

import android.annotation.SuppressLint
import android.app.Notification
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import androidx.annotation.StringRes
import androidx.core.app.NotificationChannelCompat
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat

/** 全部通知都从这里发出。新邮件可能在没有界面时到达，因此不使用 Tauri 的通知插件。 */
object Notifier {
  const val MESSAGE = "messageId"
  const val REALTIME_ID = 1
  const val SIGN_IN_ID = 2
  private const val SUMMARY_ID = 3
  private const val UPDATE_ID = 4

  private const val MAIL = "mail"
  private const val STATUS = "status"
  private const val UPDATE = "update"

  fun message(context: Context, id: Long, title: String, text: String) {
    val open = intent(context).putExtra(MESSAGE, id)
    // 每封邮件使用不同的请求码，否则后一条会覆盖前一条的目标。
    val pending = PendingIntent.getActivity(context, id.toInt(), open, FLAGS)
    val notification =
        mail(context)
            .setContentTitle(title)
            .setContentText(text)
            .setContentIntent(pending)
            .build()
    post(context, "message", id.toInt(), notification)
  }

  fun summary(context: Context, count: Int) {
    val text = context.resources.getQuantityString(R.plurals.new_messages, count, count)
    val notification =
        mail(context)
            .setContentTitle(text)
            .setContentIntent(PendingIntent.getActivity(context, 0, intent(context), FLAGS))
            .build()
    post(context, null, SUMMARY_ID, notification)
  }

  /** 前台服务必须带有的常驻通知。 */
  fun ongoing(context: Context, @StringRes title: Int): Notification {
    channel(context, STATUS, R.string.channel_status, NotificationManagerCompat.IMPORTANCE_LOW)
    return NotificationCompat.Builder(context, STATUS)
        .setSmallIcon(R.drawable.ic_notification)
        .setContentTitle(context.getString(title))
        .setContentIntent(PendingIntent.getActivity(context, 0, intent(context), FLAGS))
        .setOngoing(true)
        .setSilent(true)
        .build()
  }

  /** 更新期间应用会退出，用通知告诉用户下一步。`open` 为空时打开应用。 */
  fun update(context: Context, @StringRes title: Int, open: Intent? = null) {
    channel(context, UPDATE, R.string.channel_update, NotificationManagerCompat.IMPORTANCE_DEFAULT)
    val pending = PendingIntent.getActivity(context, UPDATE_ID, open ?: intent(context), FLAGS)
    val notification =
        NotificationCompat.Builder(context, UPDATE)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(context.getString(title))
            .setContentIntent(pending)
            .setAutoCancel(true)
            .build()
    post(context, null, UPDATE_ID, notification)
  }

  private fun mail(context: Context): NotificationCompat.Builder {
    channel(context, MAIL, R.string.channel_mail, NotificationManagerCompat.IMPORTANCE_DEFAULT)
    return NotificationCompat.Builder(context, MAIL)
        .setSmallIcon(R.drawable.ic_notification)
        .setCategory(NotificationCompat.CATEGORY_EMAIL)
        // 锁屏上是否显示内容由系统设置决定，默认只显示应用名。
        .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
        .setAutoCancel(true)
  }

  private fun channel(context: Context, id: String, @StringRes name: Int, importance: Int) {
    val channel =
        NotificationChannelCompat.Builder(id, importance)
            .setName(context.getString(name))
            .build()
    NotificationManagerCompat.from(context).createNotificationChannel(channel)
  }

  // 用户没有授权时，系统会直接忽略。
  @SuppressLint("MissingPermission")
  private fun post(context: Context, tag: String?, id: Int, notification: Notification) {
    NotificationManagerCompat.from(context).notify(tag, id, notification)
  }

  private fun intent(context: Context) =
      Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)

  private const val FLAGS = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
}
