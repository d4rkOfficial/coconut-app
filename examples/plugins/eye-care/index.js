// 护眼滤镜 V2 示例：Coconut.define 生命周期 + ui / page 权限。
// 安装：把整个 eye-care 目录放进 %APPDATA%\com.coconut.launcher\plugins\。

const CSS = `
  .eye-care-card {
    position: absolute;
    right: 20px;
    bottom: 20px;
    padding: 10px 14px;
    border-radius: 12px;
    background: rgba(28, 24, 18, 0.86);
    color: #f3e6cf;
    font-size: 12px;
    line-height: 1.6;
    box-shadow: 0 12px 30px rgba(0, 0, 0, 0.4);
    pointer-events: auto;
  }
`;

let overlayId = 0;

Coconut.define({
  onReady() {
    Coconut.ui.injectCss('eye-care', 'html { filter: sepia(0.22) saturate(1.05) !important; }');
    overlayId = Coconut.ui.overlay({
      html: '<div class="eye-care-card">护眼滤镜已开启（sepia 22%）</div>',
      css: CSS,
    });
    Coconut.log('护眼滤镜已挂到工具箱页面，浮层 id =', overlayId);

    // 3 秒后演示一次隐藏 / 显示。
    Coconut.setTimeout(() => {
      if (!overlayId) return;
      Coconut.ui.hide(overlayId);
      Coconut.setTimeout(() => {
        if (overlayId) Coconut.ui.show(overlayId);
      }, 600);
    }, 3000);
  },
  onStop() {
    Coconut.ui.injectCss('eye-care', '');
    if (overlayId) Coconut.ui.remove(overlayId);
    overlayId = 0;
  },
});
