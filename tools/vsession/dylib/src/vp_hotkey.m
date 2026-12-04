#import "vp_hotkey.h"
#import "vp_features.h"
#import "vp_log.h"

#import <AppKit/AppKit.h>
#import <Carbon/Carbon.h>
#import <dlfcn.h>
#import <stdint.h>
#import <string.h>

typedef OSStatus (*VPRegisterHotKey)(UInt32, UInt32, EventHotKeyID, EventTargetRef, OptionBits,
                                     EventHotKeyRef *);
typedef OSStatus (*VPUnregisterHotKey)(EventHotKeyRef);

#define VP_MAX_HOTKEYS 8
#define VP_HOTKEY_CONFLICT (-9878)   // eventHotKeyExistsErr

typedef struct {
    UInt32 code;
    UInt32 mods;
    EventHotKeyID hotkeyID;
    EventTargetRef target;
    EventHotKeyRef ref;
    BOOL active;
} VPHotkey;

static VPHotkey gHotkeys[VP_MAX_HOTKEYS];
static NSUInteger gHotkeyCount;

// This switch is deliberately opt-in, unlike the default-on product features: a normal run
// must never leak the shortcut. `GLANCE_VHOTKEYLEAK=1` is the REG-047 canary.
static BOOL vp_hotkey_leak_mode(void) {
    const char *value = getenv("GLANCE_VHOTKEYLEAK");
    return value != NULL && strcmp(value, "0") != 0;
}

static UInt32 vp_carbon_mods(NSEventModifierFlags flags) {
    UInt32 mods = 0;
    if (flags & NSEventModifierFlagCommand) mods |= (1u << 8);   // cmdKey
    if (flags & NSEventModifierFlagShift) mods |= (1u << 9);     // shiftKey
    if (flags & NSEventModifierFlagOption) mods |= (1u << 11);   // optionKey
    if (flags & NSEventModifierFlagControl) mods |= (1u << 12);  // controlKey
    return mods;
}

static void vp_send_hotkey(VPHotkey *hotkey, UInt32 kind) {
    EventRef event = NULL;
    OSStatus created = CreateEvent(NULL, kEventClassKeyboard, kind, GetCurrentEventTime(),
                                   kEventAttributeNone, &event);
    if (created != noErr || !event) {
        vp_log_event(@"hotkey_event_failed", @{ @"kind": @(kind), @"status": @(created) });
        return;
    }
    EventHotKeyID hotkeyID = hotkey->hotkeyID;
    SetEventParameter(event, kEventParamDirectObject, typeEventHotKeyID, sizeof(hotkeyID),
                      &hotkeyID);
    OSStatus sent = SendEventToEventTarget(event, hotkey->target);
    ReleaseEvent(event);
    vp_log_event(@"hotkey_delivered", @{
        @"kind": @(kind),
        @"code": @(hotkey->code),
        @"mods": @(hotkey->mods),
        @"status": @(sent),
    });
}

OSStatus vp_register_hotkey(UInt32 code, UInt32 mods, EventHotKeyID hotkeyID,
                            EventTargetRef target, OptionBits options, EventHotKeyRef *outRef) {
    if (!vp_feature_enabled("VHOTKEY")) {
        if (outRef) *outRef = NULL;
        vp_log_event(@"hotkey_register_refused", @{ @"code": @(code), @"mods": @(mods) });
        return VP_HOTKEY_CONFLICT;
    }
    if (gHotkeyCount >= VP_MAX_HOTKEYS) {
        if (outRef) *outRef = NULL;
        return VP_HOTKEY_CONFLICT;
    }
    VPHotkey *hotkey = &gHotkeys[gHotkeyCount++];
    hotkey->code = code;
    hotkey->mods = mods;
    hotkey->hotkeyID = hotkeyID;
    hotkey->target = target;
    hotkey->active = YES;
    hotkey->ref = (EventHotKeyRef)hotkey;
    if (outRef) *outRef = hotkey->ref;
    vp_log_event(@"hotkey_registered", @{
        @"code": @(code),
        @"mods": @(mods),
        @"signature": @(hotkeyID.signature),
        @"id": @(hotkeyID.id),
    });
    return noErr;
}

OSStatus vp_unregister_hotkey(EventHotKeyRef ref) {
    for (NSUInteger index = 0; index < gHotkeyCount; index++) {
        VPHotkey *hotkey = &gHotkeys[index];
        if (hotkey->ref != ref) continue;
        BOOL leak = vp_hotkey_leak_mode();
        if (!leak) hotkey->active = NO;
        vp_log_event(@"hotkey_unregistered", @{
            @"code": @(hotkey->code),
            @"mods": @(hotkey->mods),
            @"leaked": @(leak),
        });
        return noErr;
    }
    return noErr;
}

BOOL vp_hotkey_handle_key(NSEvent *event) {
    if (!vp_feature_enabled("VHOTKEY")) return NO;
    NSEventType type = event.type;
    if (type != NSEventTypeKeyDown && type != NSEventTypeKeyUp) return NO;
    UInt32 code = (UInt32)event.keyCode;
    UInt32 mods = vp_carbon_mods(event.modifierFlags);
    for (NSUInteger index = 0; index < gHotkeyCount; index++) {
        VPHotkey *hotkey = &gHotkeys[index];
        if (!hotkey->active || hotkey->code != code || hotkey->mods != mods) continue;
        vp_send_hotkey(hotkey, type == NSEventTypeKeyDown ? kEventHotKeyPressed
                                                           : kEventHotKeyReleased);
        return YES;
    }
    return NO;
}

NSArray<NSDictionary *> *vp_hotkey_state(void) {
    NSMutableArray *out = [NSMutableArray arrayWithCapacity:gHotkeyCount];
    for (NSUInteger index = 0; index < gHotkeyCount; index++) {
        VPHotkey *hotkey = &gHotkeys[index];
        [out addObject:@{
            @"active": @(hotkey->active),
            @"code": @(hotkey->code),
            @"mods": @(hotkey->mods),
            @"signature": @(hotkey->hotkeyID.signature),
            @"id": @(hotkey->hotkeyID.id),
            @"target": @((uintptr_t)hotkey->target),
            @"leak_mode": @(vp_hotkey_leak_mode()),
        }];
    }
    return out;
}

// Interpose the Carbon registration. The real chord is never claimed: the replacement returns a
// fake ref and records the target/id. This is the only safe way to exercise the production
// RegisterEventHotKey path while the user is present.
#define VP_INTERPOSE(replacement, replacee)                                                    \
    __attribute__((used)) static struct { const void *replacement; const void *replacee; }     \
        _vp_interpose_##replacee __attribute__((section("__DATA,__interpose"))) = {            \
            (const void *)(uintptr_t)&replacement, (const void *)(uintptr_t)&replacee}

VP_INTERPOSE(vp_register_hotkey, RegisterEventHotKey);
VP_INTERPOSE(vp_unregister_hotkey, UnregisterEventHotKey);

void vp_hotkey_install(void) {
    void *original = dlsym(RTLD_NEXT, "RegisterEventHotKey");
    vp_log_event(@"hotkey_installed", @{
        @"original": @(original != NULL),
        @"enabled": @(vp_feature_enabled("VHOTKEY")),
        @"leak_mode": @(vp_hotkey_leak_mode()),
    });
}
