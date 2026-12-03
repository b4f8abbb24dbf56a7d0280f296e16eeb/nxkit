#import <QuartzCore/CAMetalLayer.h>
#import <UIKit/UIKit.h>
#import <dispatch/dispatch.h>
#include <stdbool.h>
#include <stdint.h>

// The device runtime owns guest execution, GCKeyboard and GCController.
typedef struct NxkitPrepared NxkitPrepared;
extern NxkitPrepared *nxkit_prepare(const char *bundle, const char *home);
extern bool nxkit_start(NxkitPrepared *prepared, void *layer, uint32_t maximum_fps);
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
@property(nonatomic) BOOL attempted;
@property(nonatomic) BOOL started;
@property(nonatomic, weak) UIWindowScene *activeScene;
@property(nonatomic) NxkitPrepared *prepared;
- (void)startIfActive;
@end

@implementation GameApp
- (void)startIfActive {
    UIWindowScene *scene = self.activeScene;
    if (scene == nil || self.view.window.windowScene != scene) return;
    if (self.prepared != NULL) {
        NxkitPrepared *prepared = self.prepared;
        self.prepared = NULL;
        self.started = nxkit_start(prepared, (__bridge void *)self.view.layer,
                                   (uint32_t)scene.screen.maximumFramesPerSecond);
    }
    if (self.started) nxkit_set_active(true);
}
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
    if (app.view == nil) {
        app.view = [[GameView alloc] initWithFrame:self.window.bounds];
        app.view.userInteractionEnabled = NO;
    }
    UIViewController *controller = [[UIViewController alloc] init];
    controller.view = app.view;
    self.window.rootViewController = controller;
    [self.window makeKeyAndVisible];
    [app.view layoutIfNeeded];
}

- (void)sceneDidBecomeActive:(UIScene *)scene {
    GameApp *app = (GameApp *)UIApplication.sharedApplication.delegate;
    if (app.view.window.windowScene != scene) return;
    app.activeScene = (UIWindowScene *)scene;
    if (!app.attempted) {
        app.attempted = YES;
        NSString *run = [NSBundle.mainBundle.resourcePath stringByAppendingPathComponent:@"nxkit"];
        NSString *home = NSHomeDirectory();
        dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
            @autoreleasepool {
                NxkitPrepared *game = nxkit_prepare(run.fileSystemRepresentation, home.fileSystemRepresentation);
                if (game != NULL) {
                    dispatch_async(dispatch_get_main_queue(), ^{
                        GameApp *current = (GameApp *)UIApplication.sharedApplication.delegate;
                        current.prepared = game;
                        [current startIfActive];
                    });
                }
            }
        });
    }
    [app startIfActive];
}

- (void)sceneWillResignActive:(UIScene *)scene {
    GameApp *app = (GameApp *)UIApplication.sharedApplication.delegate;
    if (app.activeScene != scene) return;
    app.activeScene = nil;
    if (app.started) nxkit_set_active(false);
}

- (void)sceneDidDisconnect:(UIScene *)scene {
    [self sceneWillResignActive:scene];
    self.window.rootViewController = nil;
    self.window = nil;
}
@end

int main(int argc, char **argv) {
    @autoreleasepool {
        return UIApplicationMain(argc, argv, nil, NSStringFromClass(GameApp.class));
    }
}
