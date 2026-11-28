import { webview } from '@kit.ArkWeb';
import { abilityAccessCtrl, common, Permissions, Want } from '@kit.AbilityKit';

@Entry
@Component
struct Index {
  controller: webview.WebviewController = new webview.WebviewController();

  openExternal(uri: string): void {
    try {
      const ctx = this.getUIContext().getHostContext() as common.UIAbilityContext;
      const want: Want = {
        action: 'ohos.want.action.viewData',
        uri,
      };
      ctx.startAbility(want).catch(() => {});
    } catch {
      // Ignore if external viewer is unavailable.
    }
  }

  onBackPress(): boolean {
    this.controller.runJavaScript(
      '(function(){' +
      'var d=document.querySelector("dialog[open]");if(d){d.close("cancel");return "1";}' +
      'var p=document.querySelector("details.popover[open]");if(p){p.open=false;return "1";}' +
      'var va=document.getElementById("voice-actions");if(va&&!va.hidden){va.dispatchEvent(new KeyboardEvent("keydown",{key:"Escape",bubbles:true}));return "1";}' +
      'var c=document.getElementById("chat");if(c&&c.classList.contains("menu-open")){var sc=document.getElementById("sidebar-close");if(sc)sc.click();return "1";}' +
      'var s=document.getElementById("search-panel");if(s&&s.open){s.open=false;return "1";}' +
      'var x=document.getElementById("page-close");if(x&&!x.hidden){x.click();return "1";}' +
      'var call=document.getElementById("call-panel");if(call&&!call.hidden){return "call";}' +
      'return "0";})()'
    ).then((handled: string) => {
      const ctx = this.getUIContext().getHostContext() as common.UIAbilityContext;
      if (handled === '"call"' || handled === 'call') {
        ctx.moveAbilityToBackground().catch(() => {});
      } else if (handled === '"0"' || handled === '0') {
        ctx.moveAbilityToBackground().catch(() => {
          ctx.terminateSelf().catch(() => {});
        });
      }
    }).catch(() => {});
    return true;
  }

  async permit(request: PermissionRequest): Promise<void> {
    if (request.getOrigin() !== 'resource://rawfile/') {
      request.deny();
      return;
    }
    const resources = request.getAccessibleResource();
    const permissions: Permissions[] = [];
    for (const resource of resources) {
      let permission: Permissions;
      if (resource === ProtectedResourceType.VIDEO_CAPTURE) permission = 'ohos.permission.CAMERA';
      else if (resource === ProtectedResourceType.AUDIO_CAPTURE) permission = 'ohos.permission.MICROPHONE';
      else {
        request.deny();
        return;
      }
      if (!permissions.includes(permission)) permissions.push(permission);
    }
    if (!permissions.length) {
      request.deny();
      return;
    }
    try {
      const ctx = this.getUIContext().getHostContext() as common.UIAbilityContext;
      const result = await abilityAccessCtrl.createAtManager().requestPermissionsFromUser(ctx, permissions);
      if (result.authResults.length === permissions.length && result.authResults.every((n: number) => n === 0)) {
        request.grant(resources);
      } else {
        request.deny();
      }
    } catch {
      request.deny();
    }
  }

  build() {
    Column() {
      Web({ src: $rawfile('index.html'), controller: this.controller })
        .javaScriptAccess(true)
        .domStorageAccess(true)
        .fileAccess(false)
        .geolocationAccess(false)
        .onOverrideUrlLoading((request: WebResourceRequest): boolean => {
          const url = request.getRequestUrl();
          if (url === 'resource://rawfile/index.html') return false;
          if (request.isRequestGesture() && (url.startsWith('https://') || url.startsWith('http://'))) {
            this.openExternal(url);
          }
          return true;
        })
        .onConfirm((event): boolean => {
          if (!event) return false;
          let settled = false;
          const finish = (accepted: boolean): void => {
            if (settled) return;
            settled = true;
            if (accepted) event.result.handleConfirm();
            else event.result.handleCancel();
          };
          AlertDialog.show({
            title: 'Confirmar',
            message: event.message,
            autoCancel: true,
            primaryButton: {
              value: 'Cancelar',
              action: () => finish(false),
            },
            secondaryButton: {
              value: 'Confirmar',
              fontColor: '#f25454',
              action: () => finish(true),
            },
            cancel: () => finish(false),
          });
          return true;
        })
        .onPermissionRequest(event => { if (event) this.permit(event.request); })
        .width('100%').height('100%')
    }.width('100%').height('100%')
  }
}
