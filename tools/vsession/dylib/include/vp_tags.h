// Event tags carried in kCGEventSourceUserData. The real user's events carry neither tag and are
// dropped; the driver is the only source of tagged events.
#ifndef VP_TAGS_H
#define VP_TAGS_H

#define VP_TAG_LOCAL 0x474C4E4CLL   // 'GLNL' — deliver to one of our windows
#define VP_TAG_GLOBAL 0x474C4E47LL  // 'GLNG' — another app owns the point: feed global monitors
#define VP_TAG_RAW 0x474C4E52LL     // 'GLNR' — let the app route the screen point in-process

#endif
