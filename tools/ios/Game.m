#import <QuartzCore/CAMetalLayer.h>
#import <UIKit/UIKit.h>
#include <stdbool.h>
#include <stdint.h>

// The device runtime owns guest execution, GCKeyboard and GCController.
extern bool nxkit_start(void *layer, const char *bundle, const char *home,
                        uint32_t maximum_fps, char *error, size_t capacity);
extern void nxkit_set_active(bool active);

@interface GameView : UIView
@end

@implementation GameView
+ (Class)layerClass { return CAMetalLayer.class; }

- (void)layoutSubviews {
    [super layoutSubviews];
    CGFloat scale = self.window.screen.scale;
    if (scale > 0) {
        CAMetalLayer *layer = (CAMetalLayer *)self.layer;
        layer.contentsScale = scale;
        layer.drawableSize = CGSizeMake(self.bounds.size.width * scale, self.bounds.size.height * scale);
    }
}
@end

@interface GameApp : UIResponder <UIApplicationDelegate>
@property(nonatomic, strong) GameView *view;
@property(nonatomic) BOOL started;
@end
@implementation GameApp
@end

@interface GameScene : UIResponder <UIWindowSceneDelegate>
@property(nonatomic, strong) UIWindow *window;
@end

@implementation GameScene
- (void)scene:(UIScene *)scene willConnectToSession:(UISceneSession *)session
      options:(UISceneConnectionOptions *)options {
    UIWindowScene *display = (UIWindowScene *)scene;
    GameApp *app = (GameApp *)UIApplication.sharedApplication.delegate;
    self.window = [[UIWindow alloc] initWithWindowScene:display];
    BOOL first = app.view == nil;
    if (first) {
        app.view = [[GameView alloc] initWithFrame:self.window.bounds];
        app.view.userInteractionEnabled = NO;
    }
    UIViewController *controller = [[UIViewController alloc] init];
    controller.view = app.view;
    self.window.rootViewController = controller;
    [self.window makeKeyAndVisible];
    [app.view layoutIfNeeded];
    if (first) {
        char error[1024] = {0};
        NSString *run = [NSBundle.mainBundle.resourcePath stringByAppendingPathComponent:@"nxkit"];
        app.started = nxkit_start((__bridge void *)app.view.layer,
                                  run.fileSystemRepresentation,
                                  NSHomeDirectory().fileSystemRepresentation,
                                  (uint32_t)display.screen.maximumFramesPerSecond, error, sizeof(error));
        if (!app.started) NSLog(@"nxkit-host: %s", error);
    }
}

- (void)sceneDidBecomeActive:(UIScene *)scene {
    GameApp *app = (GameApp *)UIApplication.sharedApplication.delegate;
    if (app.started) nxkit_set_active(true);
}

- (void)sceneWillResignActive:(UIScene *)scene {
    GameApp *app = (GameApp *)UIApplication.sharedApplication.delegate;
    if (app.started) nxkit_set_active(false);
}

- (void)sceneDidDisconnect:(UIScene *)scene {
    self.window.rootViewController = nil;
    self.window = nil;
}
@end

int main(int argc, char **argv) {
    @autoreleasepool {
        return UIApplicationMain(argc, argv, nil, NSStringFromClass(GameApp.class));
    }
}
