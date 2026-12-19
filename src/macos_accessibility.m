// macOS-only AppKit helpers, compiled by build.rs:
// 1. A KVO bridge for the universal-access preferences (Reduce motion,
//    Increase contrast). GTK's macOS settings backend does not expose them,
//    so the Rust side (src/appearance.rs) installs this observer and re-reads
//    the values with `defaults` whenever they change. The callback always
//    runs on the main thread, which is where GTK lives.
// 2. rappel_set_dock_icon(): GTK's quartz backend never assigns
//    NSApplication.applicationIconImage, so the Dock shows a generic tile
//    even when launched via `open Rappel.app`. Loading the bundle's .icns
//    explicitly makes the tile show Rappel's own icon.
#import <AppKit/AppKit.h>

@interface HSVAccessibilityObserver : NSObject
@property(nonatomic, copy) void (^block)(void);
@end

@implementation HSVAccessibilityObserver
- (void)observeValueForKeyPath:(NSString *)keyPath
                      ofObject:(id)object
                        change:(NSDictionary *)change
                       context:(void *)context {
  self.block();
}
@end

// Set the Dock tile's icon explicitly. GTK's quartz backend never assigns
// NSApplication.applicationIconImage, so even when the app is launched via
// LaunchServices (`open Rappel.app`) the Dock shows a generic/terminal-style
// tile instead of the bundle's icon. Loading the .icns ourselves fixes that.
// Must run on the main thread before GTK starts its run loop;
// sharedApplication creates the NSApplication lazily.
void rappel_set_dock_icon(const char *icon_path) {
  if (icon_path == NULL) {
    return;
  }
  NSImage *icon = [[NSImage alloc] initWithContentsOfFile:@(icon_path)];
  if (icon == nil) {
    return;
  }
  [NSApplication sharedApplication].applicationIconImage = icon;
}

void rappel_observe_accessibility(void (*callback)(void *), void *data) {
  static HSVAccessibilityObserver *observer;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    observer = [HSVAccessibilityObserver new];
    observer.block = ^{
      callback(data);
    };
    NSUserDefaultsController *controller =
        [NSUserDefaultsController sharedUserDefaultsController];
    // The controller mirrors its defaults into KVO-compliant `values.*`
    // key paths, so System Settings toggles arrive without polling.
    [controller addObserver:observer
                 forKeyPath:@"values.reduceMotion"
                    options:0
                    context:NULL];
    [controller addObserver:observer
                 forKeyPath:@"values.increaseContrast"
                    options:0
                    context:NULL];
  });
}
