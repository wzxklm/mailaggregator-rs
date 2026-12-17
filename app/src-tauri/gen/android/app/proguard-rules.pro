# JNI 按完整名称查找这些方法，不能重命名或移除。
-keep class io.github.wzxklm.mailaggregator.NativeCore {
  public static <methods>;
  native <methods>;
}
