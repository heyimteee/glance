| REG | Tier | Class | Area | Guard | Structural fix? |
|---|---|---|---|---|---|
| REG-001 | headless | timer/ordering | compact-media | UI-tree | impossible |
| REG-002 | headless | state-staleness | media-clock | behaviour (core+fake) | impossible |
| REG-003 | headless | state-staleness | media-adapter | unit | impossible |
| REG-004 | headless | state-staleness | media-clock | behaviour (core+fake) | impossible |
| REG-005 | headless | state-staleness | media-clock | behaviour (core+fake) | impossible |
| REG-006 | headless | derived-format | media-labels | behaviour (core+fake) | impossible |
| REG-007 | visible | state-staleness | overlay-style | live AppKit | impossible |
| REG-008 | headless, visible | duplicate-truth | compact-media | UI-tree | impossible |
| REG-009 | headless | timer/ordering | compact-media | behaviour (core+fake) | caught |
| REG-010 | visible | geometry | media-labels | behaviour+UI | caught |
| REG-011 | headless | parse/validation | media-coverage | behaviour (core+fake) | no |
| REG-020 | headless | geometry | presentation | UI-tree | impossible |
| REG-021 | headless | perf/CPU | compact-pill | behaviour (core+fake) | caught |
| REG-022 | headless | input-routing | compact-pill | behaviour (core+fake) | caught |
| REG-023 | headless | timer/ordering | presentation | behaviour (core+fake) | caught |
| REG-024 | headless | state-staleness | hover | behaviour (core+fake) | impossible |
| REG-025 | headless | state-staleness | hover | behaviour (core+fake) | impossible |
| REG-026 | headless, visible | async-completion | settings-hover | behaviour (core+fake) | impossible |
| REG-027 | headless | state-staleness | settings-hover | behaviour (core+fake) | impossible |
| REG-028 | headless | duplicate-truth | hover | behaviour (core+fake) | impossible |
| REG-029 | headless | duplicate-truth | hover | behaviour (core+fake) | impossible |
| REG-030 | visible | FFI/panic | input | live AppKit | caught |
| REG-040 | headless | visual-contract | shelf-layout | UI-tree | caught |
| REG-041 | headless | parse/validation | paste | behaviour (core+fake) | impossible |
| REG-042 | headless, visible | parse/validation | paste | behaviour (core+fake) | impossible |
| REG-043 | visible | duplicate-truth | paste | live AppKit | impossible |
| REG-044 | headless | input-routing | paste | behaviour (core+fake) | caught |
| REG-045 | headless | input-routing | shelf-select | UI-tree | caught |
| REG-046 | visible | resource-lifetime | quicklook | live AppKit | impossible |
| REG-047 | headless, hidden | resource-lifetime | teardown | behaviour (core+fake) | caught |
| REG-050 | headless | state-staleness | calendar | behaviour (core+fake) | caught |
| REG-051 | headless | state-staleness | calendar | behaviour (core+fake) | impossible |
| REG-052 | headless | state-staleness | calendar | behaviour (core+fake) | impossible |
| REG-053 | headless | config-sync | calendar | behaviour (core+fake) | impossible |
| REG-054 | headless | async-completion | calendar | behaviour (core+fake) | impossible |
| REG-055 | headless | async-completion | calendar | behaviour (core+fake) | impossible |
| REG-056 | headless, visible | async-completion | settings-view | source-grep | caught |
| REG-060 | headless | FFI/panic | objc-guard | unit | impossible |
| REG-061 | headless, visible | threading/reentrancy | settings-view | live AppKit | impossible |
| REG-062 | headless | FFI/panic | objc-guard | unit | impossible |
| REG-063 | visible | duplicate-truth | settings-view | live AppKit | impossible |
| REG-064 | visible | visual-contract | settings-view | unit+live | impossible |
| REG-065 | visible | input-routing | settings-view | live AppKit | caught |
| REG-066 | headless, visible | async-completion | settings-view | grep+live | caught |
| REG-067 | headless | state-staleness | settings-telemetry | behaviour (core+fake) | impossible |
| REG-068 | visible | focus/keys | settings-view | live AppKit | caught |
| REG-069 | visible | focus/keys | activation | live AppKit | caught |
| REG-070 | headless, real-display-perf | perf/CPU | settings-build | behaviour (core+fake) | caught |
| REG-071 | headless, real-display-perf | perf/CPU | settings-panes | behaviour (core+fake) | caught |
| REG-072 | headless, visible | geometry | settings-view | source-grep | caught |
| REG-073 | headless, visible, real-display-perf | memory | settings-view | source-grep | caught |
| REG-074 | headless, real-display-perf | resource-lifetime | settings-view | source-grep | caught |
| REG-075 | headless, real-display-perf | perf/CPU | settings-telemetry | behaviour (core+fake) | caught |
| REG-076 | headless, hidden, real-cursor | input-routing | settings-view | grep+real-cursor | caught |
| REG-077 | visible | focus/keys | activation | live AppKit | caught |
| REG-078 | headless, real-display-perf | timer/ordering | settings-panes | behaviour (core+fake) | caught |
| REG-079 | headless, visible | geometry | settings-view | source-grep | caught |
| REG-080 | headless | docs/copy | settings-view | source-grep | impossible |
| REG-081 | headless, visible, real-display-perf | threading/reentrancy | settings-telemetry | behaviour (core+fake) | impossible |
| REG-090 | headless, visible | memory | settings-arch | source-grep | impossible |
| REG-091 | real-display-perf | memory | renderer | vsession | caught |
| REG-092 | headless, real-display-perf | memory | allocator | behaviour+vsession | caught |
| REG-093 | headless | identity/namespace | startup | source-grep | impossible |
| REG-094 | headless | measurement | release-gate | behaviour (core+fake) | test-side |
| REG-095 | headless, real-display-perf | measurement | release-gate | source-grep | test-side |
| REG-096 | real-display-perf | measurement | release-gate | vsession | test-side |
| REG-100 | headless | identity/namespace | data-root | unit | impossible |
| REG-101 | headless | identity/namespace | bundle | source-grep | impossible |
| REG-102 | headless | harness-artefact | harness | source-grep | test-side |
| REG-103 | headless, visible | harness-artefact | harness | source-grep | test-side |
| REG-104 | headless, real-cursor | harness-artefact | harness | source-grep | test-side |
| REG-105 | visible | harness-artefact | live-e2e | live AppKit | test-side |
| REG-106 | real-cursor | harness-artefact | real-input | gate-script text | test-side |
| REG-107 | headless, visible | harness-safety | harness | source-grep | test-side |
| REG-108 | headless | data-loss | packaging | source-grep | impossible |
| REG-109 | headless | derived-format | version | source-grep | impossible |
| REG-110 | headless | state-staleness | settings-session | behaviour (core+fake) | impossible |
| REG-111 | headless, real-display-perf | state-staleness | settings-telemetry | behaviour (core+fake) | impossible |
| REG-112 | real-display-perf | memory | renderer | vsession | caught |
| REG-113 | visible | geometry | settings-view | live AppKit | impossible |
| REG-114 | visible | geometry | share | live AppKit | caught |
| REG-115 | visible | resource-lifetime | media-helper | live AppKit | impossible |
| REG-116 | headless | timer/ordering | presentation | UI-tree | impossible |
| REG-117 | visible | threading/reentrancy | media-helper | live AppKit | impossible |
| REG-118 | headless | geometry | media-time | unit | impossible |
| REG-119 | headless | state-staleness | media-session | behaviour (core+fake) | impossible |
| REG-120 | headless, visible | state-staleness | artwork | behaviour (core+fake) | impossible |
| REG-121 | headless | parse/validation | media-parser | unit | impossible |
| REG-122 | headless | timer/ordering | media-clock | behaviour (core+fake) | impossible |
| REG-123 | headless | parse/validation | media-decode | unit | impossible |
| REG-124 | headless, real-display-perf | derived-format | settings-budget | behaviour (core+fake) | impossible |
| REG-125 | headless | state-staleness | media-revision | behaviour (core+fake) | impossible |
| REG-126 | visible | threading/reentrancy | artwork | live AppKit | impossible |
| REG-127 | headless | duplicate-truth | motion | behaviour+UI | impossible |
| REG-128 | headless | state-staleness | media-source | behaviour (core+fake) | impossible |
| REG-129 | headless | parse/validation | media-helper | source-grep | impossible |
| REG-130 | real-cursor | harness-artefact | harness | real-cursor | test-side |
| REG-131 | headless | docs/copy | docs | UI-tree | impossible |
| REG-132 | headless | duplicate-truth | tab-nav | UI-tree | impossible |
| REG-133 | headless | state-staleness | hover | behaviour (core+fake) | impossible |
| REG-134 | headless | derived-format | calendar | behaviour+UI | impossible |
| REG-135 | headless, real-display-perf | perf/CPU | settings-telemetry | behaviour (core+fake) | caught |
| REG-136 | real-display-perf | memory | settings-arch | vsession | impossible |
| REG-138 | real-display-perf | harness-artefact | release-gate | gate-script text | test-side |
| REG-139 | headless, real-display-perf | state-staleness | artwork | behaviour (core+fake) | impossible |
| REG-140 | headless | state-staleness | displays | behaviour (core+fake) | caught |
| REG-141 | headless | state-staleness | battery | behaviour (core+fake) | impossible |
| REG-142 | headless | state-staleness | calendar-worker | behaviour (core+fake) | impossible |
| REG-143 | headless | FFI/panic | build-profile | source-grep | impossible |
| REG-144 | headless | async-completion | settings-view | source-grep | caught |
| REG-145 | headless | state-staleness | settings-view | source-grep | impossible |
| REG-146 | headless | measurement | release-gate | source-grep | test-side |
| REG-147 | headless | docs/copy | release-gate | meta-guard | impossible |
| REG-148 | headless, real-cursor | harness-artefact | real-input | grep+real-cursor | test-side |
| REG-149 | headless | threading/reentrancy | calendar-worker | behaviour (core+fake) | impossible |
| REG-150 | headless | timer/ordering | preview | behaviour (core+fake) | impossible |
| REG-151 | headless | identity/namespace | data-root | unit+grep | impossible |
| REG-152 | headless | identity/namespace | bundle | source-grep | impossible |
| REG-153 | headless | perf/CPU | hover-log | unit+grep | impossible |
| REG-178 | real-cursor | harness-artefact | real-input | gate-script text | test-side |
| REG-177 | headless | harness-artefact | vsession | gate-script text | test-side |
| REG-176 | real-cursor | harness-artefact | real-input | gate-script text | test-side |
| REG-175 | real-cursor | harness-artefact | real-input | gate-script text | test-side |
| REG-174 | real-cursor | harness-safety | real-input | gate-script text | test-side |
| REG-173 | hidden | harness-artefact | vsession | vsession | test-side |
| REG-172 | headless | harness-safety | harness | gate-script text | test-side |
| REG-171 | hidden | harness-artefact | vsession | vsession | test-side |
| REG-170 | headless | harness-safety | harness | gate-script text | test-side |
| REG-158 | headless | harness-artefact | gate-meta | meta-guard | test-side |
| REG-159 | visible | harness-artefact | harness | gate-script text | test-side |
| REG-160 | hidden | harness-safety | vsession | vsession | test-side |
| REG-161 | visible | harness-artefact | harness | gate-script text | test-side |
| REG-162 | hidden | harness-artefact | harness | gate-script text | test-side |
| REG-163 | hidden | harness-artefact | harness | gate-script text | test-side |
| REG-164 | hidden | harness-artefact | harness | vsession | test-side |
| REG-165 | headless | harness-safety | vsession | unit | test-side |
| REG-166 | hidden | harness-artefact | vsession | source-grep | test-side |
| REG-167 | hidden | harness-artefact | harness | gate-script text | test-side |
| REG-168 | headless | harness-safety | harness | gate-script text | test-side |
| REG-169 | headless | resource-lifetime | vsession | source-grep | impossible |
| REG-157 | hidden | harness-artefact | vsession | vsession | test-side |
| REG-156 | hidden, visible | harness-artefact | vsession | vsession | test-side |
| REG-155 | hidden | harness-artefact | vsession | vsession | test-side |
| REG-154 | real-cursor | harness-artefact | harness | real-cursor | test-side |
| REG-179 | headless | measurement | release-gate | source-grep | test-side |
| REG-180 | headless | harness-safety | harness | source-grep | test-side |
| REG-181 | real-cursor | harness-safety | harness | source-grep | test-side |
| REG-182 | headless, hidden | harness-artefact | harness | gate-script text | test-side |
| REG-185 | headless | harness-artefact | harness | gate-script text | test-side |
| REG-190 | hidden | harness-artefact | vsession | gate-script text | test-side |
| REG-191 | hidden | perf/CPU | vsession | source-grep | caught |
| REG-186 | headless | harness-artefact | harness | gate-script text | test-side |
| REG-187 | hidden, visible | harness-artefact | harness | gate-script text | test-side |
| REG-188 | headless | harness-artefact | harness | gate-script text | test-side |
| REG-189 | hidden | harness-artefact | harness | source-grep | test-side |
| REG-183 | hidden | harness-artefact | harness | gate-script text | test-side |
| REG-184 | hidden | harness-artefact | harness | source-grep | test-side |
