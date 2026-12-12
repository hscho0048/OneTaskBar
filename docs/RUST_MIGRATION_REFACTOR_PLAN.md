# OneTaskBar Rust 전면 이전·리팩토링·연속곡률(G2 Squircle) 마스터 계획서

- **작성일**: 2026-12-10
- **대상 범위**: `native/src/` 전체(367개 파일, 70,589줄), `native/packaging/`, `native/tools/`, `.github/workflows/`, 루트 `tools/`, 루트 고아 파일 `QuickWidgetChecks.cs`, 레거시 C# `src/`(392개 파일, 48,831줄)
- **곡률 참조 규격**: `c:\Users\choho\note-taking\docs\continuous-corner-curvature-plan.md`
- **현재 환경**: `rustc 1.94.0` / `cargo 1.94.0` 설치 확인 완료
- **코드 대조 검증(2026-12-10)**: 본 문서의 `file:line` 주장 약 470건을 `native/src`와 대조해 틀린 수치·인용 위치·과장된 결함 서술을 고쳤다. 정적 대조만으로 확정하지 못해 **구현 전에 실행 화면·측정으로 확인해야 하는 항목**: 세로 독 `"9+"` 배지 잘림과 Island 미디어 림 상단 잘림(§2.2), 숨김 서피스에 대한 `Trim()`의 실제 회수량과 모든 MiB/VRAM 추정치(§4), Island·MediaCard·DetailPanel·SearchPanel의 프레임당 재생성 주장(§5.2~5.3), §6.2 #4(스레드 대 `SettingsWindow` 수명)·#12(데드락 재현)·#15(소멸 순서)·#16·#17 일부, §6.3의 Takeover/앱바/DPI·모니터 항목 대부분, §7.2의 `SettingsPages` 죽은 블록 개수.

---

## 0. 문서 개요 및 정량 목표 (Executive Summary & Targets)

### 0.1 코드베이스 전수 검수 현황 요약

| 구분 | 현재 상태 (실측) | 비고 |
| --- | --- | --- |
| 활성 네이티브(C++) 소스 | `native/src/` **367개 파일 / 70,589줄** (`MinGW-w64` C++20, Win32 + D3D11 + D2D1.1 + DirectWrite + WIC + DirectComposition + 수동 WinRT ABI) | `CMakeLists.txt:25` `GLOB_RECURSE`로 전체 컴파일 |
| 레거시 C# 소스 | `src/` **392개 파일 / 48,831줄** (.NET Framework 4.8 WPF) | `.github/workflows/signed-candidate.yml`, `Build-Package.ps1 -> tools/Setup.cs`, `Make-LocTables.pl -> src/Loc*.cs`, `Package.appxmanifest` 4곳에서 여전히 결합 |
| 테스트·프로브 프로덕션 혼입 | **21개 Check/Probe 파일(~3,789줄) + 프로덕션 클래스/CLI 내장 프로브(~900줄) = 약 4,700줄** | 배포 바이너리 `OneTaskBarNative.exe`에 무조건 포함됨 |
| 곡률 API 분포 (`native/src`) | `FillRoundedRectangle` **113회(51파일)**, `DrawRoundedRectangle` **68회(21파일)**, `CreateRoundedRectangleGeometry` **23회(14파일)**, `D2D1::RoundedRect` **194회(54파일)** vs `\bSquircle\(` **16회(10파일, 선언·`iconshape::`·`IconStudio::` 포함 — `otb::Squircle` 실호출은 7곳)** | `Surface::SetGlassShape` 호출 25곳 중 프로덕션 22곳은 전부 `squircle=false` (**`squircle=true`는 `main.cpp:184,866` 프로브/데모 2곳뿐**, 나머지 1곳은 `SettingsProbe.cpp:118`) |
| 원형 API 분포 (`native/src`) | `FillEllipse / DrawEllipse / CreateEllipseGeometry` **64회(24파일)** + `FillRoundedRectangle` 정원 편법 다수 | 원형 요소는 G2 변환 시 정사각둥근화 방지 필수 |
| 메모리 기준선 (`docs/HANDOFF.md` A1A4) | Fresh Idle Private WS: **124 MiB(stable) / 162 MiB(beta)**<br>Used Private WS: **161 MiB(stable) / 221 MiB(beta)**<br>(Fresh는 미디어 없음, Used는 패널 순회 후 미디어 재생 중 — 동일 조건 비교가 아님. main+guard 합산, 관리자 헬퍼 제외) | 시작 시 22개 서피스 생성 + 숨김 시 GPU 스왑체인 미해제 + 다중 워처·무제한 캐시가 주원인 |

### 0.2 4대 목표 및 정량 기준(KPI)

1. **연속곡률(G2 Squircle) 전면 통합 + 원형 100% 보존**
   - 현재 혼재된 4+1종 곡률(`n=2.0` 원호, `n=2.6` Island Soft, `n=3.2` Island Tile, `n=5.0` `Shapes::Squircle`, `n=2.8` `IconShape`)을 단일 G2 연속곡률 엔진(`CornerShape::{ContinuousG2, Circle, Pill}`)으로 통일한다.
   - 모든 원형 요소(`w == h`, `r >= w/2`, `50%` / `Ellipse`)는 예외 없이 진정한 원(`Circle`)으로 유지한다.
   - 모든 중첩 컨테이너에 `inner = max(0, outer - padding)` 동심(concentric) 규칙과 플러시 테두리 인셋 규칙을 적용한다.
2. **더 적은 메모리 사용**
   - Fresh Idle Private WS: **124~162 MiB → 45~65 MiB 이하**
   - Used Private WS(전 패널 사용 후): **161~221 MiB → 80~100 MiB 이하** (~55~65% 절감)
3. **기존 코드 위험성 완전 제거**
   - P0 보안·권한 경계 취약점 **5건**, P0 메모리 안전성·UAF·버퍼오버플로·데드락·SEH UB **16건**(18건 검토, 2건은 코드 대조 결과 결함 아님), P1 크래시 복구·데이터 무결성·기능 버그 **16건+**을 Rust 소유권/타입 시스템 및 아키텍처 개선으로 원천 제거한다.
4. **더 최적화된 CPU/GPU 사용 및 부드러운 애니메이션**
   - 상시 아이들 폴링(`PinnedTray` 1Hz `PrintWindow`, `Dock` 700ms 전체 리페인트, `LiveSources` 1s 설정 재파싱·3s 작업표시줄 UIA, `InputIndicator` 250ms, `FullscreenMedia` 500ms) 제거 → Idle CPU **0.05% 미만**.
   - 이중 배속 중첩(`FluidSpeedPercent * FluidMotionSpeed`, 최대 4배)을 단일 속도 설정으로 통합, `FrameClock::Tick` 매 프레임 스텝 벡터 복사 제거, `RunMessageLoop` 무메시지 블로킹 제거, 애니메이션 경로를 단일 VSync `FrameClock` + DirectComposition GPU 비주얼 변환으로 통합한다.

---

## 1. 연속곡률(G2 Continuous Corner Curvature) 전환 설계

참조 문서 `continuous-corner-curvature-plan.md`의 핵심 원리를 Windows Direct2D / DirectComposition / WIC 아키텍처에 맞게 이식한다.

### 1.1 참조 스펙의 Windows/Direct2D 해석 및 매핑

- **핵심 원리**: 일반 원호(`RoundedRect`, G1 접선 연속)는 직선 구간(곡률 `0`)에서 코너 접점 순간 곡률 `1/r`로 불연속 점프해 시각적 이음새(seam)가 보인다. 연속곡률(G2, Apple-style Squircle)은 직선에서 코너 중앙으로 곡률이 0에서 부드럽게 증가·감소하도록 3차 베지어(또는 G2 클로소이드 근사)로 연결한다.
- **참조 스펙 원칙 매핑**:
  - **단일 토큰 사다리**: 하드코딩된 수십 개 반경 숫자를 `RadiusToken` 단일 소스로 통합한다.
  - **미세 반경 원칙 (`< 8px`)**: 8 DIP 미만의 작은 칩/진행바/아이콘 내부 요소는 시각 차이가 미미하므로 기존 경량 표현 또는 표준 G2 토큰 하한을 사용하되 불필요한 레이어 오버헤드를 만들지 않는다.
  - **캡슐/필(`Pill`, `w != h` 이고 `r >= min(w,h)/2`)**: 반경이 단변의 절반에 클램프되므로 원형 끝캡(semicircular cap)을 유지한다.
  - **정원(`Circle`, `w == h` 이고 `r >= w/2` 또는 `Ellipse`)**: 스쿼클을 적용하면 정원이 둥근 사각형으로 변질되므로 **절대 스쿼클화하지 않고 100% 원형 유지**한다.
  - **중첩 반경(Concentricity)**: 안쪽 요소 반경은 반드시 `max(0, outer_radius - padding)` 규칙을 따른다.
  - **클립·스트로크·글래스·리프랙션 일체화**: `overflow:hidden` 자식 클립, 외곽 테두리, `HostBackdrop` 글래스 클립, `Refraction` SDF가 모두 동일한 G2 경로를 공유해 1px 틈새나 모서리 돌출을 없앤다.

- **현재 C++ 코드베이스의 4+1 혼재 곡률 문제**:
  1. `D2D1::RoundedRect` / `CreateRoundedRectangleGeometry` / `FluidLook::Membrane` (`ui/FluidLook.cpp:226` `k = 0.5523f`): G1 원호(`n=2.0`) — 54개 파일 194곳 + 프로덕션 `Surface::SetGlassShape` 22곳 전체.
  2. `ui/Shapes.cpp:37-54` (`Squircle(bounds, radius, exponent = 5)`): 초타원 `n=5.0`, 코너당 49점(48분할) `AddLines`(총 196점 폴리라인), 호출마다 392바이트 `Table` 값복사 + 경로 매번 재생성. `n=5.0` 호출은 `main.cpp:188,870`(프로브/데모), `gfx/Surface.cpp:314`(`main.cpp:184,866`의 `squircle=true` 경유), `Dock.cpp:728`뿐.
  3. `island/IslandSquircle.cpp:39,49,67,79`: `kSoft = 2.6`, `kTile = 3.2` 혼용. 특히 `Outline()`(`:44-51`)는 `radius >= half - 0.5f`에서 원호(`n=2.0`)를 쓰다가 작아지면 `n=2.6`으로 급변해 모핑 중간(`height ≈ 93`)에 모서리가 튐.
  4. `ui/IconShape.cpp:18,235-267`: 앱/폴더 아이콘 전용 `kExponent = 2.8` (96개 큐빅 베지어 캐시).
  5. `system/NotificationImages.cpp:158-169`: CPU 원호 SDF(`size * 0.2f`, `sqrt(dx*dx + dy*dy)`).

### 1.2 단일 G2 연속곡률 지오메트리 엔진 (`otb-theme::geometry`)

Rust `otb-theme` 크레이트에 **단일 기하 엔진**을 둔다.

```rust
pub enum CornerShape {
    /// G2 연속곡률(기본 smoothing = 0.60, Apple-style continuous corner).
    /// 코너당 3개 큐빅 베지어(총 12세그먼트)로 직선->최대곡률->직선을 G2 연속 연결.
    /// radius >= min(w,h)/2 - eps 구간에서도 연속적으로 캡슐에 수렴해 모핑 팝이 없음.
    ContinuousG2 { radius: f32, smoothing: f32 },
    /// 정원: FillEllipse / DrawEllipse / CreateEllipseGeometry 강제 (절대 squircle 금지)
    Circle,
    /// 캡슐/필: w != h, r = min(w, h) / 2 원형 끝캡 유지
    Pill,
    /// 앱 아이콘 마스크 전용 (기존 iconshape::kExponent=2.8 또는 G2 선택 가능하도록 분리)
    IconSquircle,
}
```

- **폴리라인 → 큐빅 베지어 + LRU 지오메트리 캐시**:
  - `Shapes.cpp`의 196-선분 폴리라인을 코너당 3개 큐빅 베지어(`AddBezier`, 사각형당 총 12세그먼트)로 대체해 정점 수를 16배 줄이고 고DPI(100%~300%)에서도 각짐 없는 G2 곡선을 생성한다.
  - `GeometryCache`: `(width_q, height_q, radius_q, shape_kind, groove_opt)`를 키로 `ID2D1PathGeometry`를 LRU 캐시(예: 128엔트리)하여 프레임당 지오메트리 재생성 0회를 달성한다.
- **`RadiusToken` 단일 토큰 체계**:
  - `micro = 2.0`, `media_xs = 4.0`, `chip = 8.0` (`--radius-chip`), `control_sm = 10.0`, `control = 12.0` (`--radius-control` / 입력창/콤보), `card_sm = 16.0` (`--radius-tile`), `card = 22.0` (`--radius-panel`), `panel = 24.0~28.0`, `window = 28.0` (`--radius-dialog`), `launcher = 32.0`, `island_card = 38.0~46.0`.
  - 동심 헬퍼: `pub fn concentric(outer: f32, inset: f32) -> f32 { (outer - inset).max(0.0) }`.
- **공통 스트로크 & SDF 규격 통일**:
  - `draw_g2_stroke(ctx, rect, shape, width, brush)`는 항상 `inset = width * 0.5`, `inner_radius = (radius - inset).max(0.0)`로 계산해 0.125~0.4 DIP 틈새/클립 밖 블리드 및 음수 반경 버그를 구조적으로 방지한다.
  - `Surface::set_glass_shape` (`gfx/Surface.cpp:303-325`): `squircle` 인자가 캐시 키(`glassRadius`/`glassShape`만 비교, `:305-307`)에 저장·비교되지 않는 버그를 수정하고, `CornerShape` 자체를 캐시 키로 삼아 모든 둥근 패널/팝업/카드 서피스가 기본으로 G2 경로를 DComp `ICompositionClip`으로 쓰도록 전환한다(원형 서피스 예: Dock Start 버튼은 `CornerShape::Circle`, 캡슐 독 바는 `CornerShape::Pill` 명시).
  - `FluidLook::Membrane` (`ui/FluidLook.cpp:226-263`): `k = 0.5523f` 원호 베지어 대신 G2 연속곡률 코너 + 홈(groove) 파임 경로를 생성한다.
  - `Refraction` SDF (`ui/Refraction.cpp:36-51`): 원호 SDF 대신 G2 연속곡률 SDF(또는 D2D/HLSL GPU 셰이더에서 동일 G2 거리 함수)로 교체해 유리 외곽 클립과 리프랙션 림이 100% 일치하게 한다.
  - `NotificationImages.cpp:158-169`: CPU 원호 SDF(`size * 0.2f`)를 GPU G2 클립 또는 G2 SDF(+0.5 반올림 프리멀티플라이 수정 포함)로 교체한다.

### 1.3 전체 영역별 곡률 변환 매트릭스 (G2 전환 vs 원형 유지 vs 캡슐 유지)

#### A. `core` / `gfx` / `ui` (`native/src/gfx/*`, `native/src/ui/*`)

| 파일:라인 | 심볼 / 요소 | 현재 구현 및 반경 | 목표 분류 및 변경 내용 |
| --- | --- | --- | --- |
| `gfx/Surface.cpp:303-325` | `Surface::SetGlassShape` | `squircle=false` 기본 원호(프로덕션 22곳 전체), `squircle` 인자 캐시 키 미포함 | **`G2` 기본화** + `CornerShape` 캐시 키 포함 (`Circle`/`Pill` 명시 지원) |
| `ui/Shapes.cpp:37-54` | `Squircle` | `n=5.0`, 196 폴리라인, 392B `Table` 매번 복사 | **폐기 후 `otb-theme::geometry` 12-베지어 G2 + 캐시로 교체** |
| `ui/IconShape.cpp:18,235-267` | `iconshape::Squircle` / `FillSquircle` | `kExponent=2.8`, 96 베지어 | `CornerShape::IconSquircle` 분리 유지(또는 G2 옵션화) + `otb-theme::geometry` 공유 |
| `ui/Material.cpp:32,78,89,106,113,124,193,204,216` | `Flat`, `LensRim`, `GlassPlate`, `Outline`, `Film`, `Rim` | 원호 `RoundedRect`, `max(0)` 누락, `LensRim` `.55` 틈새 | **`G2`** + `concentric` + `width*0.5` flush 인셋 통일 |
| `ui/Material.cpp:154` | `DockPlateBody` | 원호 `RoundedRect` | **`Pill`** (독 바 캡슐 유지) |
| `ui/Material.cpp:163-165` | `Card` (pre-9.5) | `min({r, 18, h/2})` (`w/2` 누락) | **`G2`** + `min(w/2, h/2)` 클램프, 하드캡 18 제거 또는 토큰화 |
| `ui/DockLook.cpp:84,116,138,147` | `Fill` (`PaintDock` / `PaintStart`) | 원호 `RoundedRect` | `PaintDock`은 **`Pill`**, `PaintStart`는 **`G2`** |
| `ui/Draw.cpp:68-69` | `draw::Cover` | `CreateRoundedRectangleGeometry` + `PushLayer` | **`G2`** 경로 클립(`Circle` 오버로드 별도 지원) |
| `ui/FluidLook.cpp:46,74,91,101,145,202,226,282,296,319` | `Fill`, `Field`, `Rim`, `Morph`, `Membrane`, `Ghost`, `Wipe`, `Sweep` | 원호 `RoundedRect` / `Membrane(k=0.5523)` | **`G2`** (`Rim`이 `r >= min(w,h)/2` 정원이면 **`Circle`** 분기 필수!) |
| `ui/FluidLook.cpp:165,167,176,307` | `Orb` (헤일로·링·글린트), `Wipe` 광원 | `FillEllipse` / `DrawEllipse` | **`Circle` 100% 유지** |
| `ui/FluidArrival.cpp:75,87,92,106` | `FluidArrival` 글래스/림/클립 | 원호 + `:87` 무인셋 `0.4 DIP` 클립 밖 블리드 | **`G2`** + `:87` `0.4 DIP` 인셋 수정 |
| `ui/TileOptics.cpp:94-96` | `Pulse` | 인셋 `.55`인데 `radius` 미감소 | **`G2`** + `radius - 0.55` 수정 (미사용 `Tile/LiquidEdge/TileShadow/Flare`는 삭제) |
| `ui/Refraction.cpp:36-51` | `Distance` SDF | 원호 SDF | **`G2` SDF**로 교체(또는 GPU 이펙트 이관) |
| `ui/GlassMenu.cpp:55,71,139` | 메뉴 외곽(`24`/`18`) & 행 하이라이트(`12`) | 원호, 행 `12` vs 동심 `17` 불일치 | **`G2`** (`Radius::Panel(24)` + 행 `concentric(24, 7) = 17`) |
| `ui/BatteryPill.cpp:63,85,150` | 배터리 캡슐 | `height/2` 원호 클립/필 | **`Pill` 유지** |
| `ui/PillSlider.cpp:50-131` | `DrawGlassSlider`, `DrawClassicSlider` | 트랙/필 `min(w,h)/2`, `:64/:80` 인셋 `.65`·스트로크 `.65` → 0.325 틈새, `:113` 무인셋 블리드 | **`Pill` 유지** (작은 채움 점 `p<10`은 **`Circle`**), 인셋/스트로크 틈새 수정 |
| `ui/ScrollView.cpp:50` | 스크롤바 썸 | `2, 2` 하드코딩 | **`Pill` 유지**, `min(w,h)/2` 적용(`bar==17` 대응) |
| `ui/MediaCard.cpp:320,395,665` | 외곽 카드, 포스터 커버(`20` 이중 클립) | 원호 + 중복 레이어 | **`G2`** + 중복 `CreateRoundedRectangleGeometry` 제거 |
| `ui/MediaCard.cpp:277,291` | `DrawWave` 트랙/진행바 | `1.6` / `1.8` 얇은 바 | **`Pill` 유지** |
| `ui/MediaCard.cpp:297,300,302,515,520,560,681,697,700` | 웨이브 글로우/썸/코어, 전송 원형 버튼, 셔플(`13`), 링 모핑, 리플 | `FillEllipse` / `FillRoundedRectangle(13)` | **`Circle` 100% 유지** (셔플 `:520`을 `FillEllipse`로 통일) |
| `ui/MediaCardClassic.cpp:43,50,61,75,80,83,103` | 유휴 바(`43`), 카드(`28`), 커버(`9`), 시크바(`3`), 썸(`4.5`), 재생(`18`) | 카드/커버 원호, `:77` 무인셋 | 카드/커버 **`G2`**, 바/시크 **`Pill`**, 썸/재생 **`Circle` 유지** |
| `ui/Glyphs.cpp` | 24×24 아이콘 SVG 경로 | 내장 원/둥근사각 아트워크 | 벡터 아이콘 아트워크 그대로 유지(단, 파싱 결과 캐시) |

#### B. `dock` / `island` / `activity` (`native/src/dock/*`, `native/src/island/*`, `native/src/activity/*`)

| 파일:라인 | 심볼 / 요소 | 현재 구현 및 반경 | 목표 분류 및 변경 내용 |
| --- | --- | --- | --- |
| `dock/Dock.cpp:377`, `DockSides.cpp:87` | Start 버튼(`40x40, r=20`) | `SetGlassShape(..., 20, false)` + `Plate` | **`Circle` 100% 유지** |
| `dock/Dock.cpp:104,378,565,689,795,806`, `DockSides.cpp:88,122`, `DockDex.cpp:91` | Apps/Status 바(`44, r=22`), 구분선, 진행바, 전경 점(`12x4`), Dex Finder(`r=14`) | 캡슐/필 | **`Pill` 유지** (세로 독 진행바 버그 수정) |
| `dock/Dock.cpp:722,777,783,785,806,817,1018`, `DockSides.cpp:191`, `DockOverflow.cpp:158`, `DuoStatus.cpp:69,75,121` | 알림 광원, 빨강/흰색 읽지않음 점, 한자리 배지(`14x14`/`15x15`), 3점, 백그라운드 앱 점(`4x4`), Duo 충전 링/볼륨 점 4개 | `FillEllipse` / 정원 `RoundedRect` | **`Circle` 100% 유지** (두 자리 `"9+"`는 `Pill` 확장, 세로 독 짤림 수정) |
| `dock/Dock.cpp:728` | 미아이콘 플레이스홀더 (`30x30, r=9`) | `Squircle(box, 9)` (`n=5.0`) | **`G2`** (`Radius::IconTile = 9`) |
| `dock/DockOverflow.cpp:77-78` | 오버플로 글래스 패널 (`r=24`) | 원호 + 직각 스크롤 클립(`:145`) | **`G2`** (`Radius::Panel = 24`) + 내부 G2 클립 적용 |
| `dock/PinnedTrayView.cpp:85` | 인라인 트레이 호버 (`22x20, r=7`) | `FillRoundedRectangle` | **`G2`** (`Radius::ControlSm = 7`) |
| `dock/TrayPanel.cpp:113,195,219` | 트레이 패널 (`r=28`), 셀 호버(`18*zoom`) | 원호, 셀 호버 비동심(`18 > 28-14`) | **`G2`** (`Radius::Panel = 28`, 셀 `concentric(28, 14) = 14*zoom`) |
| `dock/WindowDrop.cpp:37,40,119,140` | 드롭 존 프리뷰(`r=24`), 취소 힌트(`140x34, r=17`) | 원호 | 드롭 존 **`G2`** (`Radius::Panel = 24`), 힌트 **`Pill`** |
| `dock/WindowPreview.cpp:23,146,192,204,216,222,226` | 팝업(`r=8`!), 버튼(`r=8`), 타일(`r=10`), 썸네일(`r=8`), 닫기(`24x24, r=12`), DWM 썸네일 | 외곽 8 너무 뾰족 + DWM 직각 돌출 + 닫기 `RoundedRect` | 외곽/타일/썸네일 **`G2`** (`20~24` / `12` / `8`) + 우물 G2, DWM 썸네일은 사각형을 우물 곡선 안쪽으로 들여 배치(합성 레이어라 클립 불가, WGC 비용으로 제외, §9.1); 닫기 호버는 **`Circle` 유지** |
| `dock/TopBar.cpp:87,282,310,313,320..359,343` | TopBar 캡슐들(`h=18/20`), 미디어 커버(`13x13, r=4`), 알림 더보기 점(`r=1.6`) | 캡슐 + 비동심 커버 + 충전 `22 > 20` 넘침 | 캡슐 **`Pill`**, 커버 **`G2`**(`concentric(9, 2.5)=6.5`), 점 **`Circle` 유지**, 충전 높이 `<=20` 수정 |
| `island/Island.cpp:667,679,686,695` | Idle/Compact/Level 필, 위성 원(`12..24`), 확장 카드(`38`), 노티스(`29`) | 원호 + 위성 원 | 필 **`Pill`**, 위성 **`Circle` 유지**, 카드 **`G2`** (`38` / `29`) |
| `island/IslandMac.cpp:27,33,55,82,89,108,124,182,193,244,267` | 컴팩트/카드 커버(`3.5`/`5`), 일시정지 바(`1.5`), 액티비티 원형 버튼(`36x36`), 위성 커버(`0.62*half`), 슬라이더/EQ/시크바 | 원호 + `DrawEllipse`/`FillEllipse` | 커버/정지바 **`G2`**, 액티비티 버튼·위성커버 **`Circle` 유지**, 슬라이더/EQ/시크 **`Pill`** |
| `island/IslandSquircle.cpp:39,49,67,74,79,283,307,345,370..398` | 카드(`46`), 컴팩트 커버/타일(`10`), 반복 아이콘(`5`), 시크 노브/전송 원형 버튼(`r=21`×3)/점(`r=1.8`) | `n=2.0 -> 2.6` 점프 + `kTile=3.2` 혼재 | 카드/커버/타일/아이콘 단일 **`G2`** 통일(모핑 점프·상단 0.1 잘림 제거), 노브/전송버튼/점 **`Circle` 유지**, 시크바 **`Pill`** |

#### C. `launcher` (`native/src/launcher/*` 56개 파일)

| 파일:라인 | 심볼 / 요소 | 현재 구현 및 반경 | 목표 분류 및 변경 내용 |
| --- | --- | --- | --- |
| `LauncherPanel.cpp:142,150,768,919` | 외곽(`30/32`), `SolidPlate`, 오브-엘리먼트 모핑 | 원호 `SetGlassShape` + 원호 모핑 | **`G2`** (원 오브 `Circle` → `G2` 카드 연속 모핑), 오브(`:775..799`)는 **`Circle` 유지** |
| `FluidUnfold.cpp:91,99,171,182`, `LaunchBloom.cpp:21,93,134` | 전개 시트, 블룸(`24 -> 12`) | `Membrane(k=0.5523)` + 착지 12 하드코딩 | **`G2`** + `fromSheet` 시작 반경 전달 + Win11 8 / 최대화 0 착지, 오브는 **`Circle` 유지** |
| `StartMenu.cpp:33,219..484,359,377,430` | 외곽(`32`), 최근 썸네일(`6`), PhonePane(`27`!), 폰 베젤(`9/6`), 필 버튼들 | 원호 + PhonePane 27 비동심 | 외곽/썸네일/PhonePane(`concentric=14~16`)/베젤 **`G2`**, 필 버튼 **`Pill`** |
| `AppDrawer.cpp:32,255,265`, `TileDrag.cpp:78`, `FolderIcon.cpp:12,24` | 외곽(`32`), 버튼(`16`), 드래그 그룹(`18`), 폴더 아이콘 | 외곽/그룹 원호, 폴더 미니아이콘 무클립 | 외곽/그룹 **`G2`**, 버튼 **`Pill`**, `FolderIcon` 외곽 `IconSquircle` + 미니아이콘 클립 추가 |
| `SearchPanel.cpp:32,46,269..440`, `LauncherField.cpp:43..51` | 외곽(`32`), `kCard`(`28`), 포커스(`18`), `kWeb`(`41, r=18`), 사진(`15`), `kClose`(`40x36`), 검색바/칩 | 원호 + 비동심 + 40x36 스타디움(`r=18`) 닫기버튼 + 0.5 인셋 후 반경 미감소 스트로크(`:340,440`) | 카드(`20~24`)/하이라이트(`14~16`)/사진(`14`) **`G2`**, `kClose` **`36x36 Circle`**, 검색바/칩 **`Pill`**, `SearchPanel` 입력창 `LauncherField`로 통합 |
| `QuickPanel.cpp:55,287..621` | 외곽(`30`), 멀티로우 카드(`32`!), 미니미디어(`10`), 1행 위젯/배터리/푸터 필, 토글/앱볼륨 원 | `32 > 30` 역전 동심 + 원호 | 멀티로우 카드 **`G2(<=20~22)`** + 미니미디어 **`G2`**, 1행/슬라이더/푸터 **`Pill`**, 토글·앱볼륨 원 **`Circle` 유지** |
| `QuickClassic.cpp:112..196` | UI 8.5 액션 카드(`34`!), 연결/슬라이더/와이드 필, 원형 토글(`r=21.5/22`) | `34 > 30` 역전 동심 | 액션 카드 **`G2(<=24)`**, 연결/슬라이더/와이드 **`Pill`**, 원형 토글 **`Circle` 유지** |
| `QuickEdit.cpp:116..209` | 편집 테두리, 피커(`26`), 검색(`19`), 제거 배지(`23x23`) & 피커 디스크(`43x43`) | 원호 + `FillRoundedRectangle`로 원 그리기 | 편집 테두리/피커 **`G2(22~24)`** + 인셋 반경 일치, 힌트/검색 **`Pill`**, 제거 배지·디스크 **`FillEllipse(Circle)` 교체 유지** |
| `DetailPanel.cpp:37,47..72,445..676,791` | 외곽(`30`), 행 카드(`18/22/23`), `Row::Samsung`(`32`!), 미디어 커버(`9`), **비밀번호 박스(`r=0`)**, `DrawWash`, 배지 원(`r=19.5/21.5`), 스캔 아크 | `32 > 30`, `r=0` 흰색 박스, `DrawWash` 원호 클립 | 행 카드 **`G2(<=22)`** + 비밀번호 박스 **`G2(10~12)`** + `DrawWash` G2 클립, 배지·스캔아크 **`Circle` 유지**, 액션/초이스/슬라이더 **`Pill`** |
| `CalendarPanel.cpp:37,116,154-160` | 외곽(`30`), `"오늘"` 버튼(`17`), 오늘 원(`FillEllipse`), **선택일(`material::Card`)** | `Card`가 G2되면 선택일이 스쿼클화될 위험! | 외곽 **`G2`**, `"오늘"` **`Pill`**, **오늘 + 선택일 모두 `FillEllipse(Circle)` 명시 유지** |
| `NoticePanel.cpp:36,54,326,351,395,436,488-494,555..567`, `NoticeBanners.cpp:34,273,285,304,335,368`, `BudsPopup.cpp:30,261,300,307` | 외곽(`30/31`), 배너(`22/27/38`), 확장/미디어 카드(`28`), 캡슐(`40/64`), 로고/히어로 이미지, DND 버튼(`42x42`), Buds BT 배지(`20x20`) | 무클립 이미지 + `40 vs 64` 불일치 + DND ON/OFF 도형 불일치 | 카드 **`G2(<=22)`** + 이미지 G2(또는 원형 아바타) 클립, 폴드/버튼 **`Pill`**, **DND 버튼·Buds 배지 `Circle` 유지** |
| `NowBar.cpp:34,549..854`, `ActivityChips.cpp:55..1237` | 휴식 캡슐(`44, r=22`), 확장 플레이어(`400x466, r=22`), 칩(`44`)/확장바(`68`), 앨범아트/링/점/44x44 액션 버튼 | 확장 카드 원호, 두 모듈 간 글래스/멤브레인 불일치 | 확장 카드 **`G2`**, 기본 캡슐/칩/EQ **`Pill`**, **앨범아트·진행링·스택점·라운드아이콘·44x44 액션버튼 `Circle` 유지** |
| `Overview.cpp:191,417..511`, `Switcher.cpp:18,102..184` | 데스크톱/창 카드(`18/21`), 프리뷰 웰(`9/12`), 푸터 버튼(`18`), **40x40/30x30/24x24 원형 버튼** | 원호 + 원형 버튼에 `Card/FillRoundedRectangle` 사용 | 카드/웰 **`G2`**, 푸터 **`Pill`**, **40x40·30x30·24x24 버튼 `FillEllipse(Circle)` 교체 유지** |
| `Hud.cpp:136,142,157-158` | 볼륨/밝기 HUD (`286x60/62`) | `r=30/31` | **`Pill` 유지** |

#### D. `desktop` / `custom` / `settings` (`native/src/desktop/*`, `custom/*`, `settings/*`)

| 파일:라인 | 심볼 / 요소 | 현재 구현 및 반경 | 목표 분류 및 변경 내용 |
| --- | --- | --- | --- |
| `WidgetPresent.cpp:110..352`, `WidgetExtraTiles.cpp:398`, `WidgetTiles.cpp:234` | 비필 위젯 카드(`28`), 사진 커버(`28`), 달력 오늘 셀(`12/5`), 1행 와이드 필(`44`) | 원호 + 사진 1px 이중 클립 + 옵틱스 림 0.65 인셋 미감소 | 비필/사진/달력셀 **`G2`** (`28`/`12`/`5`) + 사진 단일 클립 + 림 반경 정렬, 1행 위젯/레벨바 **`Pill`** |
| `WidgetClockTiles.cpp:99..258`, `WidgetExtraTiles.cpp:50..316`, `WidgetActionTiles.cpp:47`, `WidgetTodoTile.cpp:89`, `WidgetWeatherTile.cpp:35` | 달 위상, 배터리/연도/CPU/RAM/스토리지 링 게이지, 아날로그 시계, 4×1 앨범아트(`68x68`), Todo 체크박스, 태양 | `FillEllipse` / `DrawEllipse` / `Arc` | **`Circle` 100% 유지** |
| `WidgetGallery.cpp:17,152,162,183..213`, `AppPicker.cpp:16,58,91..106` | 시트(`28`), 슬롯(`22`), 타일(`28*fit`), 행 호버(`16`), 필 검색/버튼 | 원호 + 갤러리 타일 클립 누락 | 시트/슬롯/타일/행 **`G2`** + 갤러리 타일 G2 클립 추가, 검색/버튼 **`Pill`** |
| `FullscreenMedia.cpp:30..487`, `FullscreenTiles.cpp:198..278`, `FullscreenCorners.cpp:88..113` | 접힌 바(`380x84, r=42`), 확장 카드(`22*zoom`), 포스터(`22->20*zoom`), 선택기(`28`), 검색(`12`), 1×1/단축 원형 버튼·비드(`36/38/66/88*fit`)·`×` 배지 | 원호 + `FullscreenTiles` 타일 클립 누락 + `Corners` 검색 `12` 불일치 | 확장/포스터/선택기 **`G2`** + 타일 G2 클립 + 검색창 **`Pill(20)`** 통일, 접힌 바/툴바 **`Pill`**, **원형 버튼/비드/오브/`×` 배지 `Circle` 유지** |
| `MediaFlight.cpp:63,374-385`, `ClipboardPanel.cpp:206,268`, `FirstRun.cpp:33,60` | 플라이트 형태, 클립보드/첫실행 시트(`30`) & 카드(`20/22`) | 72세그먼트 원호 / 시트 30 불일치 | **`G2`** (시트 `28~30` 토큰 통일, `MediaFlight` GPU 전환) |
| `SettingsWindow.cpp:346,437,447,517,534,547`, `SettingsMotion.cpp:28`, `SettingsNavigation.cpp:129..207` | 창(`28`), 좌/우 카드(`24`, 종료 `20`!), 네비 하이라이트(`17`), 보기(`16`), 드롭다운(`14`/행 `10`), 검색/스크롤바, **닫기 버튼(`36x36`)** | 원호 + 종료카드 20 + 좌측 스트로크 누락 + 닫기 `RoundedRect` | 창/카드/하이라이트/드롭다운 **`G2`** (`28`/`24`통일/`16`/`14`/`8`), 검색/스크롤바 **`Pill`**, **닫기 버튼·사이드바 아이콘(`r=14`) `Circle` 유지** |
| `SettingsBlocks.cpp:74..604`, `SettingsArt.cpp:46..140` | 콤보(`14`), 데스크톱스타일(`14`), 배경 프리뷰(`12`), **입력창(`4`!)**, 스위치 썸(`r=10`), **Glow "없음" 링(`r=8`) & Expander 배지(`18x18`)**, 스위치/칩/초이스/슬라이더, 프리뷰 아트 | 원호 + `r=4` 입력창 + `Stroke()`로 원 그리기 | 콤보/스타일/프리뷰/입력창(`10~12`) **`G2`**, 트랙/칩/초이스/슬라이더 **`Pill`**, **스위치 썸·Glow 점/없음링·Expander 배지·아트 점/노브 `Circle` (`CircleStroke` 명시!) 유지** |
| `IconStudio.cpp:217..319` | 창(`24`), 프리뷰 카드(`18`), 버튼/리스트(`14`), 검색(`12`), 선택행(`10`), 스위치 썸(`r=8`), 컬러 스와치+링(`r=11`), 슬라이더 썸(`r=9`) | 원호 + 직각 리스트 클립 + `n=2.8` 아이콘(`ui/IconShape.cpp:18`) | 창(`28` 통일)/카드/버튼/리스트/검색/행 **`G2`** + 리스트 G2 클립 추가, **스위치 썸·컬러스와치+링·슬라이더 썸 `Circle` 유지**, 트랙/슬라이더 **`Pill`** |

---

## 2. 구(舊) 디자인 디테일 및 기하·시각 결함 전수 정리

전수 검수에서 발견된 모든 시각적 부자연스러움과 결함을 수정 규격과 함께 정리한다.

### 2.1 역전된/어긋난 동심 반경(Concentricity) 일괄 교정

| 파일:라인 | 현재 (외곽 / 인셋 / 내부) | 문제점 | 수정 규격 (Rust) |
| --- | --- | --- | --- |
| `QuickPanel.cpp:55,399` | 외곽 `30` / 인셋 `18` / 멀티로우 `32` | 내부 카드가 외곽 패널보다 더 둥글어 모서리가 어긋남 | 외곽 `30`, 내부 카드 **`20`** (`concentric` 상한 `20~22`) |
| `QuickClassic.cpp:156` | 외곽 `30` / 인셋 `18` / 액션카드 `34` | 내부 카드 반경 `34`가 외곽 `30` 초과 | 액션 카드 **`22`** |
| `DetailPanel.cpp:37,564` | 외곽 `30` / 인셋 `20` / `Row::Samsung` `32` | 내부 카드 `32` > 외곽 `30` | `Row::Samsung` **`22`** (타 행 카드와 통일) |
| `StartMenu.cpp:33,377` | 외곽 `32` / 인셋 `18` / `PhonePane` `27` | 동심(`14`) 대비 과대 반경 `27` | `PhonePane` **`16`**, 내부 폰 베젤 `9`, 썸네일 `6` |
| `SearchPanel.cpp:32,46,344,406` | 외곽 `32` / `kCard` `28` / `kWeb` `h=41, r=18` | `kCard` 과대 반경, `kWeb` 어중간한 18 | `kCard` **`22`**, 아이템 **`14`**, `kWeb` **`Pill(20.5)`** 또는 `14` |
| `NoticePanel.cpp:36,326,348,436` | 외곽 `30` / 확장 `28` / 캡슐 `64(비Fluid), 40(Fluid)` | `ArriveCard(40)` vs `PaintCard(64)` 불일치 + 과대 반경 | 확장 카드 **`22`**, 폴드 캡슐 상한 `min(32, h/2)`로 양쪽 통일 |
| `TrayPanel.cpp:27,219` | 외곽 `28`(zoom 미적용) / 인셋 `12*zoom + 2` / 셀 `18*zoom` | 셀 호버가 동심(`14*zoom`)보다 큼 | 셀 호버 **`14 * zoom`** |
| `GlassMenu.cpp:55,71` | 외곽 `24` / 인셋 `7` / 행 `12` | 행 반경이 동심(`17`) 대비 너무 뾰족함 | 행 하이라이트 **`17`** (pre-9.5 `18`일 때는 **`11`**) |
| `SettingsWindow.cpp:534,547` | 드롭다운 `14` / 인셋 `6~7` / 아이템 `10` | 동심(`8`)과 불일치 | 드롭다운 `16` / 아이템 **`10`** (또는 `14` / **`8`**) |
| `SettingsNavigation.cpp:129,145,192` | 버전카드 `24` / 보기버튼 `16`, 종료카드 `20` | 콤보(`14`) 옆 보기버튼만 `16`, 종료카드만 `20` | 보기버튼 **`14`**, 좌측 모든 카드 **`24`** + Fluid 스트로크 통일 |
| `WindowPreview.cpp:23,216,226` | 외곽 `8` / 타일 호버 `10` / 썸네일 `8` (인셋 4) | 외곽이 내부보다 뾰족하고 호버-썸네일 비동심(`10-4=6`) | 외곽 **`20`**, 타일 호버 **`14`**, 썸네일 **`10`** |
| `TopBar.cpp:310-313` | 미디어 칩 `h=18, r=9` / 인셋 `2.5` / 커버 `4` | 비동심 `4` | 커버 **`6.5`** (`9 - 2.5`) |
| `WidgetGallery.cpp:17,152,213` | 시트 `28` / 슬롯 `22` / 4×4 미니 `4.7` | 22 슬롯 안에 4.7 각진 타일 부조화 | 슬롯 **`22`**에 맞춰 프리뷰 하한 **`8`** 보정 |

### 2.2 클립 누락, 테두리 틈새, 구 디자인 컴포넌트 결함 수정

1. **DWM 썸네일 및 이미지 클립 누락 수정**:
   - `WindowPreview.cpp:180-186`: `DwmUpdateThumbnailProperties`가 둥근 배경 위에 **90° 직각 그대로 합성**되어 4모서리가 튀어나옴 → (결정) DWM 썸네일은 DWM 합성 레이어라 클립이 닿지 않으므로, 썸네일을 우물 안쪽 3 DIP로 들여 사각 모서리가 반경 8 곡선 밖으로 나오지 않게 한다. WGC 캡처로 둥글게 하는 안은 VRAM·GPU 비용으로 제외(§9.1).
   - `FullscreenTiles.cpp:213-225` & `WidgetGallery.cpp:162-170`: `WidgetPresent.cpp:146`과 달리 둥근 클립 레이어가 없어 `DrawPlayer`(2×2)·`DrawDual`의 직사각 채움이 모서리를 뚫고 나옴 → 공통 `WidgetCardFrame` G2 클립 적용.
   - `DockOverflow.cpp:145` & `IconStudio.cpp:232`: `PushAxisAlignedClip` 직각 클립이 둥근 글래스/리스트 컨테이너 상하 모서리를 직선으로 잘라냄 → G2 지오메트리 `PushLayer` 클립 적용.
   - `NoticePanel.cpp:351,395`, `NoticeBanners.cpp:335,368`, `BudsPopup.cpp:300`, `FolderIcon.cpp:24`: 로고/사진/히어로/미니아이콘 무클립 사각 출력 → G2(또는 아바타 원형) 클립 적용.
   - `WidgetExtraTiles.cpp:398`: `DrawPhoto`의 중복 `r=28` 클립이 외곽 `r=28`과 1px 프린지 형성 → 단일 G2 클립으로 통합.
2. **테두리 인셋·음수 반경·블리드 일괄 수정**:
   - `Material.cpp:78`(`LensRim` `.55`/`.85` → 0.125 틈새), `PillSlider.cpp:80`(`.65`/`.65` → 0.325 틈새), `PillSlider.cpp:113` & `MediaCardClassic.cpp:77` & `FluidArrival.cpp:87`(무인셋으로 0.35~0.4 블리드), `TileOptics.cpp:77,94` & `WidgetPresent.cpp:225,243` & `SearchPanel.cpp:340,440` & `QuickEdit.cpp:180` & `Overview.cpp:447`(Rect 인셋 후 radius 미감소), `NoticePanel.cpp:54`(Rect 무인셋인데 radius `-0.5`), `IconStudio.cpp:218`(이중 0.5 인셋), `SettingsPaint.cpp:50-52` & `Material.cpp`(`radius - half` 음수 가능) → **`otb-theme::stroke_g2` 단일 헬퍼**로 100% 제거.
3. **모핑/전환 중 곡률·위치·테마 불일치 수정**:
   - `IslandSquircle.cpp:39,44-51,67,79,249-253`: `n=2.0 -> 2.6` 모핑 팝 제거, 내부 `n=3.2` 타일(`:67,79`)이 외부 `n=2.0` 필을 향해 부풀던 문제 해결, 미디어 림(`current`를 0.5 확장 + 스트로크 1.2 → 바깥 1.1 DIP까지 도달)의 상단 잘림 수정(잘림 폭은 `current.top` 위치에 따라 달라 실행 화면으로 확인 필요).
   - `FluidUnfold.cpp:128` (`fromSheet` 시작 반경 전달) & `LaunchBloom.cpp:134` (착지 반경 `12` 하드코딩 → Win11 `8` / 최대화 `0`).
   - `SearchPanel.cpp:292 vs 304` (`Fluid` vs `FluidMotion` 타이핑 클립 불일치) & `:269-274` (`kClose` `40x36` 스타디움 → `36x36` 정원).
   - `DetailPanel.cpp:668-670`: 둥근 글래스 카드 안 **0px 직각 불투명 흰색 `#FFFFFF` 비밀번호 입력창** → 테마 적응형 G2 입력창(`r=12`).
   - `SettingsBlocks.cpp:115,542-545,568`: 구(舊) WPF `r=4` 직각 입력창 + 다크/Fluid 모드 무시 `#F4F8F5` 배경 → G2 `Radius::Control(12)` + 다크/라이트 팔레트 토큰화.
   - `SettingsBlocks.cpp:290`: 세그먼트 `Choice` 외곽이 `palette.card` 위에 동일 `palette.card`를 그려 경계 안 보임 → 대비 트랙 색상 토큰 분리.
   - `TopBar.cpp:358-381`: 충전 시 `expandedHeight = 22`가 `h=20` 상태 캡슐 경계를 넘침 → `<= 20` 내부 확장으로 조정.
   - `Dock.cpp:793-799` & `DockSides.cpp:172,189-191`: 세로 독 진행바가 가로 3px로 채워지는 버그 수정, 세로 독 `"9+"` 배지 짤림 수정, 세로 독 `PillOptions=nullptr` 와트/볼트 페이드 누락 수정.
   - `NoticePanel.cpp:488-494` (DND 버튼 ON/OFF 도형 통일 → `Circle`), `CalendarPanel.cpp:154-160` (오늘/선택일 모두 `Circle`), `StartMenu.cpp:332` (`kRecentMore` `face` 누락) & `DetailPanel.cpp:631` (`Row::Network` `face` 누락).
   - `FullscreenTiles.cpp:227-231` (무인셋 단색 흰색 선택 윤곽선 → `WidgetPresent`식 블루 틴트 + 2중 대비 링), `FullscreenTiles::Chooser` & `FullscreenCorners` 피커 (불투명 슬레이트 → `GlassPlate` + 호버 상태 + 검색창 `Pill(20)` 통일), `QuickEdit.cpp:177` (Day 모드 무시 다크 피커 → 팔레트 연동), `ClipboardPanel`/`FirstRun` 시트 반경 `30 → 28` 통일, `ActivityChips`에도 `NowBar`와 동일한 글래스 백드롭/멤브레인 옵션 일관화, `WidgetExtraTiles.cpp:95` (`Bar()` `w` 초과 클램프), `ScrollView.cpp:50` (`bar/2`), `SettingsArt.cpp:67` (UI 버전 프리뷰 실제 G2 반영).

---

## 3. Rust 워크스페이스 아키텍처 및 전면 모듈화 설계

### 3.1 Rust 기술 스택 및 보일러플레이트 소멸 효과

- **컴파일러**: `rustc 1.94.0` / `cargo 1.94.0` (Cargo Workspace, LTO + `strip = "symbols"` + `panic = "abort"` 릴리스 옵션).
- **핵심 크레이트**:
  - `windows` + `windows-core` (Win32, D3D11, D2D1.1, DirectWrite, WIC, DirectComposition, `Windows.Media.Control`, `Windows.UI.Notifications.Management`, `Windows.Devices.Radios`, `Windows.Devices.Geolocation`, `Windows.System.UserProfile.LockScreen`, UIA, CoreAudio, WLAN, TaskScheduler): **수동 WinRT ABI/vtable/IID 450줄+ (`WinRt.h`, `WinComp.h`, `BackdropEffect::Effect`, `PinterfaceIid.ps1`, `____FIReference_1_boolean_INTERFACE_DEFINED__` 핵) 및 `core/Com.h` 완전 삭제**.
  - `serde` + `serde_json`: `core/Json.*` (368줄) 삭제 + 기존 `*.json` 스키마 무손실 호환 + `#[serde(flatten)]` 미등록 키 보존.
  - `tracing` + `tracing-appender`: `core/Log.*` 삭제 + 크기 제한/로테이션 로그.
  - `slotmap`: `FrameClock` O(1) 세대 핸들(클로저 복사·UAF 원천 차단).
  - `quick-xml`: `PackageLogo.cpp` 문자열 XML 파싱 대체.
  - `phf` + `aho-corasick`: `LocTables.cpp`/`LocNative.cpp`(3,394줄) 대체.
  - `zeroize`, `sha2`(또는 Win32 CNG `bcrypt`), `parking_lot` + `std::thread`/`crossbeam-channel`(고정 소수 워커·채널; `tokio` 런타임은 상주 스레드·메모리가 §4 목표와 상충하므로 쓰지 않는다).
  - SQLite: 지금처럼 시스템 `winsqlite3.dll` 동적 로드를 유지한다(`system/Sqlite.cpp:10`). `rusqlite` 번들 빌드는 바이너리·메모리만 늘린다.
- **타깃 아키텍처 정책**: 기준 타깃은 Windows ARM64(`aarch64-pc-windows-msvc`)이며 빌드·단위/통합 테스트·시각 샘플·성능 측정은 모두 ARM64 네이티브로 수행한다. 기존 x64 사용자용 병행 배포를 위해 `x86_64-pc-windows-msvc` 컴파일 호환을 유지하며, 매 검증마다 `cargo test --workspace`, `cargo check --workspace --target x86_64-pc-windows-msvc`, `cargo clippy --workspace --all-targets -- -D warnings` 3종을 실행한다. 포인터 크기/구조체 정렬/인라인 어셈블리/x64 전용 DLL 등 아키텍처 의존 코드는 금지하며 불가피 시 `#[cfg(target_arch)]`로 양쪽 모두 구현한다.

### 3.2 21개 Cargo Workspace 크레이트(라이브러리 17 + 바이너리 4) 구조 및 의존성 DAG

> **실행 파일 이름 주의**: 현재 이름 `OneTaskBarNative.exe`는 `Package.appxmanifest:7`의 `Native` 엔트리(`Native\OneTaskBarNative.exe`), `tools/Measure-Runtime.ps1 -Native`, `native/tools/Apply-*.ps1`, 제어 창 클래스 `OneTaskBar.Native.Control`에 묶여 있다. 또 `OneTaskBar.exe`는 레거시 C# 앱의 이름이고, 현재 네이티브 가드는 별도 exe가 아니라 `OneTaskBarNative.exe --guard <pid>`(`shell/Takeover.cpp:255`)이며 `OneTaskBar.Guard.exe`는 C# 가드(`tools/Guard.cs`)의 이름이다. 아래 `OneTaskBar.exe` / `OneTaskBar.Guard.exe`는 **Phase 8 최종 이름**이며, 그 전까지 Rust 빌드는 `OneTaskBarNative.exe` 이름과 `--guard` 호환을 유지하고, 개명은 매니페스트·측정·적용 스크립트와 함께 한 번에 한다.

```text
Layer 4 (Binaries)
  ├── otb-app          (OneTaskBar.exe: CLI, AppRuntime RAII, EventBus, Lazy Panel Registry)
  ├── otb-guard-bin    (OneTaskBar.Guard.exe: 트랜잭션 복구, 비상 단축키, out-of-process 미니덤프)
  ├── otb-helper       (OneTaskBar.Helper.exe: SID DACL + PID/경로 검증 Named Pipe 관리자 헬퍼)
  └── otb-qa           (통합 테스트/프로브/스크린샷 QA 전용 — 프로덕션 배포물 제외!)

Layer 3 (UI Feature Crates)
  ├── otb-dock         (Dock, DockSides, DockDex, DockOverflow, TopBar, PinnedTrayView, TrayPanel, WindowDrop, WindowPreview)
  ├── otb-island       (Island Mac/Squircle 상태머신, G2 모핑, 애니메이터)
  ├── otb-launcher     (LauncherPanel, Shared FluidUnfold, LaunchBloom, StartMenu, AppDrawer, SearchPanel, QuickPanel/Classic/Edit, DetailPanel 4페이지, Calendar, NoticePanel/Banners, BudsPopup, NowBar+ActivityChips 공통 엔진, Hud, Overview, Switcher, ClipboardPanel, FirstRun)
  ├── otb-desktop      (DesktopWidgets, WidgetCatalog, Tiles 6종, Editing/Selection/Gallery, FullscreenMedia/Tiles/Corners, MediaFlight GPU)
  └── otb-settings     (SettingsWindow, 13개 선언적 페이지 모듈, Layout/Render, Art, IconStudio)

Layer 2 (Graphics & Shared UI Engine)
  ├── otb-widgets      (Text, TextField, GlassMenu, BatteryPill, PillSlider, ScrollView, Marquee, TouchInput, OutsideClick, PowerMenu, SmoothScroller)
  ├── otb-theme        (G2 Continuous Corner Engine, RadiusToken, PaintCache, Material, FluidLook, IconShape, Glyphs, BudsSymbol, TrayArtwork, OutputKind, GPU Refraction)
  └── otb-gfx          (D3D11/D2D1.1/DWrite/WIC Device+Generation, WinComp Compositor, BackdropEffect, Lazy/Shrinkable Surface, SlotMap FrameClock, Non-blocking FramePacer)

Layer 1 (Platform, OS & Domain Backends)
  ├── otb-activity     (Activities, ClockApp Hive Parser, LiveSources 7모듈 분리)
  ├── otb-shell        (AppWindows, Icons LRU, PackageLogo quick-xml, PackageIdentity, PhoneCompanion, StartKey, AppControl, DesktopMenuEntry, LogonTask, OutsideRun, Maintenance, AdminSupport IPC, Win32 GetUserDefaultUILanguage / GetDateFormatEx)
  ├── otb-system       (싱글턴 Audio/Brightness/Wifi/DND/BudsWatcher/Bluetooth/DeviceLevels/PowerMode/SamsungPerf/PinnedTray/TrayIcons/Weather/YouTubeArtwork/SoftwareUpdate/SoundFile)
  ├── otb-winrt        (windows crate 기반 싱글턴 MediaSession, NotificationFeed/Activation/Images, Radios, WallpaperPreset, Geolocator)
  ├── otb-guard        (원자적 WindowLease: Takeover/OsdGate/ToastGate/Look/MediaFlight/FullscreenBand)
  └── otb-storage      (Atomic RMW+sync_all Store, Pins, StartData, AppCatalog, DataFolders, Safe SQLite Snapshot)

Layer 0 (Zero-Win32 Pure Rust — 100% 단위 테스트 가능)
  ├── otb-search       (Pre-folded 한/영 2벌식·초성 SearchText, Catalog, History, Linear Web URL — 단, WindowsIndex(ADO/COM)·Walker(파일시스템)는 Win32 의존이므로 trait 뒤로 빼 `otb-shell`에 구현)
  ├── otb-i18n         (Zero-Win32 순수 Rust: UTF-8 embedded tables + phf + Aho-Corasick + 날짜 서식 패턴 매핑)
  └── otb-core         (Settings 스키마, 에러, 로깅, 공통 수학/색상)
```

### 3.3 비모듈화 대형 파일 및 `custom/` 폴더 해체 매핑표

| 기존 C++ 파일 (줄수) | 혼재된 책임 (비모듈화 진단) | Rust 분할 대상 모듈 |
| --- | --- | --- |
| `main.cpp` (1,775) | 크래시 핸들러, 35+ CLI/프로브 분기, 22개 패널 즉시 생성, 700줄 람다 글루, 전역 콜백 11개 | `otb-app/cli.rs`, `runtime.rs`, `bus.rs`(타입 pub-sub), `registry.rs`(지연 생성); 프로브는 `otb-qa`로 |
| `PanelProbe.cpp` (1,093) | 스크린샷, 메시지 펌프, 스트레스 테스트, 패널 프로브 | `crates/otb-qa/*` (프로덕션 제외) |
| `dock/Dock.cpp` (1,942) | 설정 읽기, 4변/Dex 레이아웃, Start/Apps/Status 렌더, 히트테스트, 쉘훅, GDI 휘도 샘플링, 팁, 메뉴 | `otb-dock/state.rs`, `layout.rs`, `paint.rs`(`DockSides` 통합), `input.rs`, `shell_sync.rs`, `adaptive_ink.rs` (`TopBar`와 공유) |
| `launcher/ActivityChips.cpp` (1,801) | 오버플로/레이아웃, 순서 저장, 악센트 분석, 칩/카드 렌더, 듀얼 스프링, 드래그/재정렬, SelfTest | `otb-launcher/now_bar/{common.rs, layout.rs, chips_render.rs, chips_input.rs}` (`NowBar`와 10개 공통 엔진 공유) |
| `custom/LiveSources.cpp` (1,649) | 워커 루프, 프라이버시/통화, Discord UIA, Claude UIA, 브라우저/Steam/탐색기 다운로드, 작업표시줄 UIA, 집중/충전/DND, 더미 생성기 | `otb-activity/sources/{coordinator.rs, privacy_calls.rs, discord.rs, claude.rs, downloads.rs, taskbar_alerts.rs, focus_transient.rs}` + `otb-qa` |
| `launcher/DetailPanel.cpp` (1,166) | Wi-Fi(+비번폼), Bluetooth(+페어링), Power(+삼성모드), Sound(+워시/미디어/앱볼륨) 5개 화면 혼재 | `otb-launcher/detail/{host.rs, wifi.rs, bluetooth.rs, power.rs, sound.rs}` |
| `settings/SettingsPages.cpp` (1,141) | 13개 페이지 데이터+콜백 클로저 1,500개 복사, 죽은 `Gather`/`install` | `otb-settings/{schema.rs, store.rs, pages/{desktop..about}.rs}` (13개 소형 모듈) |
| `launcher/QuickPanel.cpp` (1,136) + `Classic`(220) + `Edit`(383) | 헤더/푸터/전원메뉴, 보드 레이아웃, 렌더, 6개 워처 직접 소유, 50+ private 필드 | `otb-launcher/quick/{state.rs, layout.rs, render.rs, classic.rs, edit.rs}` + 공유 `otb-system` 버스 + 공유 `PowerMenu` |
| `launcher/LauncherPanel.cpp` (1,120) | 24개 가상함수 거대 베이스, 배치, 글래스, 4종 모션 엔진, Fluid Element/Orb/Focus 연출(350줄), LL 훅 | `otb-launcher/panel/{host.rs, placement.rs, fluid_elements.rs}` + 공유 `OutsideClick` |
| `launcher/NowBar.cpp` (1,047) | 다중 배치, 앨범 톤, 멤브레인/캡슐/플레이어 렌더, 드래그/러버, 자체 `AudioWatcher` | `otb-launcher/now_bar/{common.rs, bar_layout.rs, bar_render.rs, bar_input.rs}` |
| `launcher/NoticePanel.cpp` (858) + `NoticeSwipe.cpp` (131) | 전경앱 `WinEventHook`, 그룹핑/모핑, 무제한 로고 캐시, 미디어카드, 스와이프 | `otb-launcher/notice/{seen_tracker.rs, panel.rs, card_render.rs, swipe.rs}` |
| `settings/SettingsWindow.cpp` (807) + `Nav`(224) + `Motion`(66) | 창, DPI, 스크롤, 드롭다운, 155줄 구형 프로브 내장, 사이드바, 모션 | `otb-settings/{window.rs, state.rs, navigation.rs, motion.rs, dropdown.rs}` |
| `island/Island.cpp` (721) + `Mac`/`Squircle` | 우선순위 상태머신, 2종 스타일, 4타이머+FrameClock 혼재, 호스트/훅 | `otb-island/{state.rs, geometry.rs, animator.rs, render_mac.rs, render_squircle.rs, host.rs}` |
| `ui/MediaCard.cpp` (709) + `Classic`(115) | 팔레트, 시크/웨이브/리플, 앱 매칭/실행, 3종 렌더러 | `otb-widgets/media_card/{controller.rs, palette.rs, render_modern.rs, render_classic.rs}` + `otb-shell/app_matcher.rs` |
| `launcher/Overview.cpp` (692) | 가상데스크톱 COM/레지스트리+캡처, 패킹, DWM 썸네일, 렌더, 비동기 키주입 | `otb-shell/virtual_desktops.rs` + `otb-launcher/overview/{packer.rs, thumbnails.rs, view.rs}` |
| `dock/TopBar.cpp` (691) | 좌우 캡슐, `MediaDrop`, IME 폴링, 전원, 아트워크 | `otb-dock/topbar/{layout.rs, paint.rs, media_drop.rs, ime.rs, power.rs, artwork.rs}` |
| `launcher/StartMenu.cpp` (681) & `AppDrawer.cpp` (431) | 중복 폴더/드래그 호스팅, 중복 전원메뉴, 휴대폰 패널 | `otb-launcher/shared/folder_grid.rs`, `otb-launcher/start/{menu.rs, phone_pane.rs}`, `otb-launcher/drawer.rs` |
| `desktop/FullscreenMedia.cpp` (654) & `FullscreenTiles.cpp` (625) | 풀스크린 모핑+렌더+타일 보드+선택기+입력 | `otb-desktop/fullscreen/{media.rs, motion.rs, paint.rs, tiles_layout.rs, tiles_board.rs, tiles_input.rs}` |
| `system/MediaSession.cpp` (641) | 수동 WinRT ABI, 3종 detached 스레드, 커버/선명화 | `otb-winrt/media_session.rs` (단일 싱글턴 서비스 + 채널 브로드캐스트) |
| `launcher/SearchPanel.cpp` (638) | 검색 실행, 매프레임 레이아웃, 중복 검색필드, 중복 스크롤 | `otb-launcher/search/{panel.rs, layout.rs}` + `otb-widgets/{TextField, SmoothScroller}` |
| `settings/SettingsBlocks.cpp` (630) + `Paint`(103) + `Art`(171) | 더블패스 레이아웃, 위젯 그리기 16종, 프리뷰 | `otb-settings/{layout.rs, render.rs, art.rs}` + `otb-widgets` 공통 컨트롤 |
| `desktop/WidgetEditing.cpp` (582) + `ExtraTiles`(413) + `Present`(407) | JSON CRUD, 배치/스냅, 메뉴, 시스템/네트워크/스토리지/앱/사진 타일, 카드 프레젠테이션 | `otb-desktop/widgets/{store.rs, placement.rs, menus.rs, primitives.rs, tiles_system.rs, tiles_media_photo.rs, present.rs, card_paint.rs}` |
| `activity/Activities.cpp` (581) + `ClockApp.cpp` (169) | 녹화 폴더 스캔, 시계 앱 레지스트리 하이브 파서, 워커 | `otb-activity/{model.rs, recordings.rs, clock_hive.rs, service.rs}` |
| `launcher/NoticeBanners.cpp` (544) | 필터/정책, Galaxy Connect, 사운드 큐, 배너 창 풀 | `otb-launcher/banners/{policy.rs, pool.rs, paint.rs}` |
| `settings/IconStudio.cpp` (543) | `icons.json` 저장소, PNG/ICO 내보내기, 창 UI | `otb-settings/icon_studio/{store.rs, export.rs, window.rs}` |
| `desktop/MediaFlight.cpp` (539) | 비행 곡선 수학, 캡처, 크래시 리스, 렌더러 | `otb-desktop/flight/{shape.rs, capture.rs, lease.rs, flight.rs}` |
| `ui/IconShape.cpp` (520) & `Glyphs.cpp` (516) | 64px 아이콘 분석/오버라이드/렌더; 350줄 SVG 문자열 분기 | `otb-theme/icon_shape/{analyze.rs, overrides.rs, render.rs}`, `otb-theme/glyphs.rs` (`GlyphId` enum + 캐시) |
| `ui/LocTables.cpp` (2,919) + `LocNative.cpp` (475) | 3,308쌍 UTF-16 C++ 배열 | `assets/i18n/*.json` + `otb-i18n` (UTF-8 `phf` + Aho-Corasick) |

- **`custom/` 폴더 (18개 파일) 전면 해체**: `custom/`은 커스텀 빌드 임시 적재 폴더이므로 완전 해체한다 — `ClipboardPanel`→`otb-launcher`+`otb-system`, `FirstRun`→`otb-launcher`+`otb-shell`, `CrashLog`→`otb-core`/`otb-guard-bin`, `SeenStore`→`otb-storage`, `Rubber`→`otb-widgets`, `InputIndicator`→`otb-system`, `Look`→`otb-core`(설정)+`otb-guard`(브라우저 창 속성)+`otb-shell`(ExplorerPlaces), `Power`→`otb-system/power_telemetry.rs`, `Widgets`→`otb-desktop`+`otb-system/device_icons.rs`, `LiveSources`→`otb-activity/sources/*`.
- **공유 서비스 버스 도입**: `AudioWatcher`(소유 클래스 9개 + 보조 모니터당 Dock/NowBar 복제 → 1), `MediaSession`(8→1, NowBar만 이미 모니터 간 공유), `DoNotDisturb`(4→1), `WifiWatcher`(Dock·TopBar·QuickPanel 3 + 네트워크 위젯 타일당 1 + 보조 모니터 Dock당 1 → 1), `Brightness`(2→1), `Radios`(2→1), `LoadCatalog()` 결과 `vector<CatalogApp>` 상주 사본(SearchPanel·Overview·Switcher·AppPicker 4개 + 임시 재로드 6곳 → 1)로 축소해 OS/COM 구독과 워커 스레드를 단일 소유한다.

---

## 4. 메모리 사용량 대폭 절감 계획 (124~221 MiB → 45~65 MiB Idle 목표)

현재 `Measure-Runtime.ps1` 실측치(Fresh Private WS 124~162 MiB / Used 161~221 MiB)의 원인을 파일 단위로 특정하고 제거한다.

### 4.1 숨김 `Surface` GPU 백킹 스토어 해제/축소 및 지연 생성

현재 `main.cpp:886-1193`는 부팅 직후 **12~22개 이상의 `Surface` 창을 즉시 생성**(`start->Warm()`, `drawer->Warm()` 포함)하며, `Surface::Hide()`(`gfx/Surface.cpp:232-238`)는 `ShowWindow(SW_HIDE)` 후 4초 뒤 디바이스 `Trim()`(`gfx/Graphics.cpp:50-70`, `Compositor::Trim()` + `IDXGIDevice3::Trim()`)만 예약하고, **`content.surface`·`plate.surface` (각 4 B/px, 총 8 B/px) 및 `HostBackdrop` 이펙트 그래프 객체 자체는 소멸자(`:89-93`) 전까지 해제하지 않는다.** (`Trim()`이 숨긴 서피스의 백킹을 실제로 얼마나 돌려주는지는 코드로 알 수 없으므로 Phase 0 기준선 측정 때 패널별로 확인한다.)

| 대상 서피스 (`file:line`) | 현재 점유량 및 문제 | Rust 개선안 및 예상 절감 |
| --- | --- | --- |
| `Overview` (`main.cpp:1336`, `Overview.cpp:385`) | 모니터 전체 해상도 × 2레이어 (4K 기준 **~66 MiB VRAM** + `HostBackdrop`) 영구 보유 | 지연 생성 + `Hide` 즉시(또는 5s 유예 후) 스왑체인·`pictures`(데스크톱당 290 KB)·`catalog` 사본 해제 (DWM 썸네일은 이미 `Overview.cpp:292-296,384`에서 해제됨) |
| `LaunchBloom` (`main.cpp:1673`, `LaunchBloom.cpp:77,101`) | 최대화 앱 1회 실행 후 모니터 전체 높이 `FluidUnfold` 글래스(**30~66 MiB**) 영구 보유 | 1회성 완료 후 즉시 서피스 파괴 + 공유 `FluidUnfold` 사용 |
| `WindowDrop` (`dock/WindowDrop.cpp:111,136,161`) | 반화면 드롭 프리뷰(**16~33 MiB**@4K) + `hint` 영구 보유(`area.reset()` 미호출) | 드래그 종료 즉시 `area`/`hint` 서피스 파괴 |
| `FullscreenMedia` (`desktop/FullscreenMedia.cpp:75`) | 모니터 전체 DXGI 스왑체인(**~33 MiB**@4K) 닫은 후에도 영구 보유 | 닫힘 후 유예(10s) 경과 시 서피스 파괴 |
| `FullscreenBand` (`dock/FullscreenBand.cpp:37,79`), `DockDrag::ghost` (`DockDrag.cpp:42`), `WindowPreview` (`WindowPreview.cpp:67`), `DockOverflow` (`129`), `TrayPanel` (`181`), `BudsPopup` (`214`), `Switcher` (`main.cpp:1361`), `GlassMenu::spare[2]` (`GlassMenu.cpp:48`) | 모두 첫 사용 후 숨겨도 DComp `Surface` + `HostBackdrop` 영구 보유 | 유휴 팝업/고스트/메뉴는 닫힘 후 유예 타이머(15~30s) 후 GPU 백킹 해제; `GlassMenu::spare[2]` 영구 정적 슬롯 제거 |
| `FluidUnfold` (`LauncherPanel.cpp:196`) 8개 패널(`custom/ClipboardPanel` 포함) + `NoticeBanners` 최대 3개 | 패널마다 개별 `FluidUnfold` 창 보유; `NoticeBanners::retired` (`:166,505`)는 다음 알림 전까지 수 시간 잔류 | **전역 공유 `FluidUnfold` 1개**(동시에 1개 패널만 열림) + `NoticeBanners::retired` 완료 즉시 drop |
| `Island` (`IslandParts.h:13`, `Island.cpp:110`) | Idle 알약(`46x24`) 상태에서도 항상 최대 카드 크기(`380x200` DIP, **68배 과할당**) 스왑체인 유지 | Idle/Compact 크기에 맞춰 백킹 축소 또는 필요 시 확장 |
| `NowBar` (`NowBar.cpp:535`) & `ActivityChips` (`ActivityChips.cpp:906`) | 접힌 상태/숨김 상태에서도 확장 카드 합집합 크기로 스왑체인 고정 + 모니터당 `NowBar` 복제 | 현재 활성 상태 바운딩으로 리사이즈 + 숨김 시 축소 |
| `DockDex` (`DockDex.cpp:42-43`) | Dex 모드에서 숨긴 `start`/`status` `Surface` 2개 미해제 | 비활성 독 서피스 즉시 해제 |
| `DockDisplays` (`DockDisplays.cpp:137-197`) | 보조 모니터마다 3개의 독 `Surface` + `AudioWatcher` + `WifiWatcher` + `WindowPreviews` + `NowBar` 복제 | 워처는 전역 싱글턴 공유, 팝업/오버플로는 지연 생성 |

### 4.2 무제한 캐시 상한(LRU) 도입 및 중복 비트맵·데이터 제거

| 위치 (`file:line`) | 현재 메모리 누수 / 낭비 | Rust 수정안 |
| --- | --- | --- |
| `ui/Text.cpp:30-47` | `int(size * 100)` 키의 `static map<Key, Com<IDWriteTextFormat>>` **상한·해제 없음** (`BatteryPill` 23→32 애니메이션마다 수백 개 영구 누수!) | `0.5pt` 양자화 + **Window-owned LRU(64~128)** + 종료 전 `clear()` |
| `launcher/NoticePanel.cpp:299-309` | `logos` (`IWICBitmapSource* -> ID2D1Bitmap`) **알림 해제 후에도 세션 내내 영구 누적** | **Bounded LRU (32)** + 알림 삭제/패널 숨김 시 즉시 evict |
| `shell/Icons.cpp:31,93,248,266` | `Cache`/`Prefetch`/`Thumb`/`misses`/`failed` **무제한 map/set**(`Icons::Clear()` `:317-330` 호출 때만 비워지고 `misses`/`failed`는 그때도 남음), 패키지 앱 로고 경로(`:50-64`)만 요청 `pixels` 무시하고 **160px 고정 디코드**(쉘·exe 경로는 요청 크기 사용) | **Bounded LRU (GPU 256 / WIC 128)** + 요청 크기 기준 디코드 + `failed` TTL/상한 |
| `settings/IconStudio.h:62`, `IconStudio.cpp:225,344,530` | `8192x8192` 임포트 시 **최대 256 MB** 무축소 보유, `Hide()` 시 미해제 | 임포트 즉시 최대 `512px` 다운스케일 + `Hide()` 시 모든 비트맵·앱 목록 해제 |
| `desktop/MediaFlight.h:104-109`, `MediaFlight.cpp:319-333,441` | 4단계 CPU 밉맵 피라미드(4K 창 최대 **~44 MB**)가 `Hide()` 후에도 앱 복원 전까지 상주 | GPU 텍스처/D2D 밉맵 전환 + 비행 종료/숨김 즉시 해제 |
| `desktop/WidgetGallery.cpp:81-84` | `Hide()` 시 52개 `WidgetTile`, 모니터별 `Wallpaper` 사본, 네트워크 타일이 만든 `WifiWatcher`(`WidgetExtraTiles.cpp:277`) 전부 잔류(다음 `Open`의 `tiles.clear()` `:64`까지) | `Hide()` 시 `tiles`·`screens`·`WifiWatcher` 즉시 해제 |
| `desktop/Wallpaper.cpp:67-141`, `WidgetTiles.h:126-127`, `WidgetExtraTiles.cpp:393-410` | `Wallpaper::Read` 피크 25 MB, `Photo` 위젯 `IWICBitmap`+`ID2D1Bitmap` 이중 보관, `WidgetTile::icons`는 `DropDrawing()`에서만 비워지고 핀 변경 시 프루닝 없음 | 스케일링 스트리밍으로 피크 축소, `Photo`는 `ID2D1Bitmap`만 유지, 핀 변경 시 `icons` 프루닝 |
| `system/MediaSession.cpp:152,212,235` | 8개 인스턴스 각각 `cover`+`sharpCover`(최대 3.6 MB × 8 ≈ **20 MB+**) + `PixelHash` 전체 픽셀 `vector<BYTE>` 복사 | **단일 `MediaSession` 서비스**로 1장만 보관 + 64px 썸네일/스트라이드 샘플 해시 |
| `system/TrayPixels.cpp:37,50` | `Frame`이 GDI DIBSection(1.1 MB) + `vector<uint32_t>` 중복 복사본 동시 유지 | 단일 슬라이스 직접 읽기(복사 제거) |
| `launcher/{StartMenu,DetailPanel,LauncherPanel}` | `StartMenu::phoneImage`(`StartMenu.h:114`), `DetailPanel::coverBitmap`(`DetailPanel.h:152`), `LauncherPanel::rimStill`(`LauncherPanel.h:198`) 숨김 시 미해제 | `Hide()` 유예 후 즉시 drop |
| `launcher/{SearchPanel,Overview,Switcher}`, `desktop/AppPicker` | 4개 클래스가 각각 전체 `std::vector<CatalogApp>` 중복 보관 | `otb-storage::AppCatalog` `Arc<[CatalogApp]>` 단일 공유 |
| `launcher/ActivityChips.h:216,219`, `system/NotificationFeed.cpp:108`, `shell/PhoneCompanion.cpp:118`, `system/YouTubeArtwork.cpp:296`, `custom/LiveSources.cpp:53,750,820,863` | 무제한 `logos`/`accents`/`shapes`/`speeds`/`lastWords` 캐시, 해상도 상한 없는 폰/유튜브 이미지(2 MB JPEG / 무제한 PNG) | 모두 LRU 상한(16~64) + 디멘션 상한(예: 512px, `PhoneCompanion` 256px) 적용 |
| `settings/SettingsArt.cpp:144`, `ui/DockLook.cpp:27-28`, `ui/IconShape.cpp:202` | 정적 `Com<ID2D1Bitmap>` / 배경 이미지 / 상시 오프스크린 DC 영구 상주 | 윈도우/뷰 소유 캐시로 이전해 숨김·디바이스 손실 시 해제 |
| `settings/SettingsPages.cpp:44-45` | `Open()`마다 300+ 블록 × 5 `std::function` ≈ **1,500개 힙 클로저** 복사 + `Hide()` 시 페이지 트리 미해제 | 정적 선언 `Block` 스키마 + 경량 `&mut PrefsStore` (`Hide()` 시 뷰 상태 해제) |
| `ui/Refraction.cpp:111-191` | `Still()` 호출 시 4개 풀버퍼 동시 할당(최대 **24 MiB** 스파이크) | 선택적 GPU D2D/HLSL 이펙트 전환 + 결과 GPU 캐싱 |
| `ui/LocTables.cpp` + `LocNative.cpp` + `Loc.cpp` | 307 KB 소스 / ~520 KB UTF-16 `.rdata` + 런타임 `unordered_map` + 4096 `cache` + $O(N \times M)$ 스캔 | UTF-8 바이너리/컴파일타임 `phf` 맵 + Aho-Corasick (메모리·바이너리 크기 >60% 절감) |
| `CMakeLists.txt:42-43` (38개 링크 라이브러리) + 테스트 4,700줄 | 드물게 쓰는 기능의 DLL(`winhttp`, `xmllite`, `wlanapi`, `bthprops`, `pdh` 등)까지 부팅 즉시 로드 (`uuid`/`wbemuuid`는 정적 GUID 라이브러리라 DLL 로드가 없으므로 대상 아님) | 테스트 코드를 `otb-qa` 바이너리로 분리 + 무거운 시스템 DLL `delay-load` 적용 |
| `ui/Draw.cpp`, `FluidLook.cpp`, `TileOptics.cpp`, `SettingsCache.cpp` | 다수 화면에서 매 프레임 브러시/그라디언트/텍스트 레이아웃/지오메트리 재할당 | `SettingsCache.cpp`의 Window-owned bounded LRU 패턴을 **`otb-theme::PaintCache`** 로 전 창 일반화 |

---

## 5. 애니메이션 최적화 및 더 부드러운 애니메이션 설계

### 5.1 `FrameClock` / `FramePacer` / 배속 시스템 재설계

1. **매 프레임 클로저 깊은 복사 & `mutable` 람다 함정 제거 (`gfx/FrameClock.cpp:83-92`)**:
   - 기존 `auto current = steps;`는 매 틱(60~240Hz)마다 `std::vector<Entry>`를 복사하고(틱당 힙 할당 최소 1회, 캡처가 큰 클로저는 추가) 복사본의 스텝을 호출하므로 클로저 내부 상태가 다음 프레임에 남지 않는다. 현재 `mutable` 람다 스텝은 없어 실제 버그는 아니고 잠재 함정이다(`native/AGENTS.md`에 "상태는 멤버에 둘 것"으로 기록, `LaunchBloom.cpp:142` 주석).
   - **Rust 개선**: `SlotMap<AnimId, Box<dyn AnimTask>>` 기반 in-place `tick(dt)` 순회 + 완료/제거 ID 지연 큐(`pending_remove`) 처리로 **프레임당 힙 할당 0회** 달성.
2. **이중 배속 중첩 정리 (`ui/Style.cpp:94,107-108`, `gfx/FrameClock.cpp:79`, `ui/FluidArrival.cpp:30` 등 `style::Pace()` 호출 21곳)**:
   - 기존에는 `FrameClock::SetPace(fluidPace)`(`FluidMotionSpeed`)가 이미 `seconds`에 배속을 곱해놓고, `SettingsWindow`, `FluidArrival`, `LauncherPanel`, `NowBar`, `ActivityChips`, `FullscreenMedia`, `WidgetPresent`, `LaunchBloom`, `NoticeBanners`, `NoticePanel`, `QuickPanel` 등 20곳에서 `style::Pace()`(`FluidSpeedPercent`, UI 버전 100 이상에서만 적용)를 **한 번 더** 곱해 0.25~4배가 된다(`MediaCard.cpp:328`만 `GetTickCount64` 기준이라 단일 적용, `ActivityChips.cpp:1016 vs 1524`는 적용 여부 불일치). 두 키는 설정 창에 슬라이더가 따로 있고(`SettingsPages.cpp:516,687`) 코드 주석(`ActivityChips.cpp:1411`)도 중첩을 전제하지만, 계층 설계라기보다 기능이 순차 추가되며 생긴 중복이다: ① 두 슬라이더의 설명이 겹치고("플루이드 애니메이션 속도" vs "앱의 모든 애니메이션 빠르기"), ② 곱셈 중첩이 비직관적이며(150%×150%=225%, 50%×50%=25%), ③ 같은 창 안에서도 열기/닫기/카드 도착은 두 값이 곱해지고 토글·스크롤·페이지 전환은 `FluidMotionSpeed`만 적용돼 템포가 어긋나고, ④ UI 9.5 + "플루이드 애니메이션 항상 켜기"에서는 `FluidSpeedPercent` 슬라이더가 먹지 않는다. **소유자 결정(2026-12-10): 하나로 합친다.**
   - **Rust 개선**: `FluidSpeedPercent`와 `FluidMotionSpeed`를 **단일 설정 키 `FluidMotionSpeed`("애니메이션 속도", 50~200%)로 통합**한다.
     - 슬라이더는 "전환과 움직임" 페이지에 1개만 두고, "플루이드 UI" 페이지의 "플루이드 애니메이션 속도" 슬라이더는 없앤다. UI 버전·플루이드 여부와 무관하게 모든 애니메이션에 같은 값이 적용된다.
     - 1회 마이그레이션: `FluidSpeedPercent`가 실제로 적용되던 조건(UI 버전 100 이상)이면 `FluidMotionSpeed = clamp(FluidMotionSpeed × FluidSpeedPercent / 100, 50, 200)`으로 기존 플루이드 체감 속도를 유지하고, 그 외에는 `FluidMotionSpeed`를 그대로 둔다. 곱이 범위를 벗어나 잘린 경우는 릴리스 노트에 적는다.
     - `FluidSpeedPercent` 키는 파일에서 지우지 않고 읽지도 않는다(미등록 키 보존 — 같은 `settings.json`을 쓰는 C# 앱과 이전 네이티브 빌드로 되돌릴 때를 위해). 마이그레이션 완료는 별도 표시 키로 기록해 두 번 곱하지 않는다.
     - `style::Pace()`와 호출 21곳의 `seconds * style::Pace()`는 삭제하고, `FrameClock`만 `pace`를 적용해 `dt = min(raw_dt * pace, max_dt)` 순서로 클램프(기존 `min(raw_dt, 0.1) * pace` 역순 버그 동시 수정).
3. **UI 스레드 60Hz 블로킹 제거 (`gfx/FrameClock.cpp:155-165`, `gfx/FramePacer.cpp:50-57`, `ui/GlassMenu.cpp:341`)**:
   - 기존 `RunMessageLoop()`는 `while (clock.Early()) FramePacer::Wait();` 동안 Win32 메시지를 전혀 펌프하지 않아 120~240Hz 모니터 + 60Hz 제한 모드에서 최대 15ms 입력 지연이 발생했다. `GlassMenu` 모달 루프는 아예 60Hz 제한을 누락했다.
   - **Rust 개선**: 단일 이벤트 루프 통합 + `DCompositionWaitForCompositorClock`을 비블로킹 데드라인 스킵/메시지 펌프(`MsgWaitForMultipleObjectsEx`)와 결합해 페이싱으로 인한 추가 입력 지연 제거, `QueryPerformanceFrequency` 부팅 시 1회 캐싱(현재 `Early()`/`RealSeconds()`/`Tick()`마다 호출), `FramePacer` `State` 원시 소유 포인터(싱글턴 1회 할당, 미해제) 정리 및 GPU 리셋 대응.
4. **물리 스프링·이징 수학 개선 (`ui/Spring.h:19-31`, `ui/Motion.h:21-44`, `ui/Style.cpp:128`)**:
   - `Spring`: 1ms 고정 오일러 루프(대형/inf `dt`면 장시간 루프 — 현재는 `FrameClock`이 `dt`를 최대 0.4s로 막아 400회가 상한, NaN은 적분 없이 통과) → **해석적 감쇠 조화 진동자(closed-form damped harmonic spring)** + `dt` NaN/상한 가드.
   - `KeySpline`: 40회 이분탐색 → 5회 Newton-Raphson; `SpringPosition`: `progress == 1.0` 끝점 0.12% 점프 스냅 제거.
   - `Style::LiquidBackdrop`: `LightEffects` 또는 `Blur == false`일 때 Fluid에서도 무거운 DWM 블러 비활성화.

### 5.2 비동기 `WM_TIMER` / 다중 클록 → 단일 VSync `FrameClock` 통합

| 파일:라인 | 현재 비동기 타이머 / 문제 | Rust 개선 |
| --- | --- | --- |
| `island/Island.cpp:237-254,614,655-661` | `kBars(33ms)`+`kScroll(33ms)` `WM_TIMER`가 `FrameClock`과 충돌; `Pace::~Pace()`가 매 `Render()`마다 `kScroll` 타이머 리셋; 충전 시 3.0s 스핀; 매 프레임 `CommandList`+`GaussianBlur`+중복 지오메트리+3중 웨이브 메쉬 생성 | 전체 모션을 단일 `FrameClock` 태스크로 통합 + 블러/지오메트리 캐싱 + 충전 완료 시 즉시 정지 |
| `ui/MediaCard.cpp:118,568,574` | `SetTimer(33/16ms)` + `GetTickCount64()`와 `FrameClock::Paced()` **이중 클록 혼용**; 매 프레임 3중 베지어 웨이브 재빌드 | `FrameClock` 단일 구동 + 웨이브 위상만 GPU 변환/캐시 경로 사용 |
| `ui/Marquee.cpp:21-35` | `GetTickCount64()`, `FrameClock` 무시, **매 프레임 `SystemParametersInfoW` + `GetSystemPowerStatus` 호출** | `FrameClock` 구동 + 전원/애니메이션 설정 상태 이벤트 캐시 |
| `dock/Dock.cpp:1047,1464` | `kBoltTimer(16ms)` `DrawStatus` 내부 재등록; 플래싱 `50ms`(20fps) 타이머 + icon당 `RadialGradient` 매 프레임 할당 | `FrameClock` VSync 통합 + 그라디언트 캐시 |
| `launcher/DetailPanel.cpp:187` | `kSpinTimer(16ms)`마다 `DrawScanIndicator` 경로/브러시 + 전체 `Lines()` 재계산 | `FrameClock` 구동 + 스캔 아크만 리페인트(또는 DComp 회전 변환) |
| `launcher/NowBar.cpp:286,862`, `ActivityChips.cpp:538,1316` | `ActivityChips` 타이머 7(`33ms`, `:1316`)이 숨김 분기(`:538-550`)에서 해제되지 않아 숨긴 채 30Hz로 깨어남(핸들러는 `shown`일 때만 그려 페인트는 없음); `NowBar` 링 타이머(1s, `:746`)도 미해제(숨김 시 no-op). `NowBar` 33ms 마키 타이머는 이미 숨김 시 해제됨(`:295`) | 통합 `NowBarMarquee` + `Hide` 시 즉시 타이머/애니메이션 중단 |
| `settings/SettingsArt.cpp:16,126`, `SettingsWindow.cpp:384-395,416,595` | `ChargePreview` `GetTickCount64` 3.9s 페이지 이탈 후에도 스핀; 닫기 페이드 중 불필요 전체 `Render()`; 카드 도착 1.1s 컷오프 팝; 캐럿 깜빡임 전체 1000x740 리페인트 | `FrameClock` 기반 + 페이지 이탈 시 즉시 정지 + 닫기 페이드 시 `Render()` 스킵 + 동적 총 도착 시간 계산 + 캐럿/null-context 이중 패스 제거 |
| `launcher/NoticeSwipe.cpp:84`, `desktop/MediaFlight.cpp:445`, `Overview.cpp:350`, `custom/Rubber.h:66` | 네 곳 모두 Fluid 전용 `style::Pace()` 미적용; `MediaFlight`만 애니메이션 끄기 설정을 무시(`NoticeSwipe`·`Overview`·`Rubber`는 이미 확인함). `dt`는 `FrameClock.cpp:79`에서 이미 클램프됨 | 공통 `FrameClock` 틱 정책으로 통합 |

### 5.3 상시 아이들 폴링 제거 및 프레임당 핫패스·DComp GPU 전환

- **상시 백그라운드 폴링 / UI 스레드 블로킹 제거**:
  1. `system/PinnedTray.cpp:165,194` + `system/TrayPixels.cpp:47,49` (**최우선**): 호스트 창이 보이는 동안 워커 스레드에서 매 1초 `PrintWindow(Shell_TrayWnd)` + `GdiFlush()` + 픽셀 해싱. 가시성 게이트(`:165`), UIA 구조 변경 이벤트(`:113`), 가시 시에만 도는 30초 폴백 스캔(`:117`)은 **이미 구현돼 있으므로**, 남은 개선은 1초 픽셀 폴링 자체를 `EVENT_OBJECT_NAMECHANGE` 등 이벤트 + 디바운스로 대체하는 것이다.
  2. `dock/Dock.cpp:161,736,763,834,866,1067,1068`: **700ms 타이머마다(앱 바가 보이는 동안, `:1492`) 전체 `DrawApps()` 리페인트** + 렌더 중 `GetWindowTextW` + 동기 `badge-seen.txt` 디스크 쓰기 + `concealed` 미정지 타이머(`kInputTimer 300ms`, `kInkTimer 1s`, `kWifiTimer`, `kClockTimer`) → 이벤트 기반 갱신(타이틀/배지 변경 이벤트 시만), 디스크 쓰기 백그라운드 디바운스, 가려짐/자동숨김 시 타이머 전면 일시정지.
  3. `dock/DockDisplays.cpp:212-214`: 시스템 전역 `EVENT_OBJECT_LOCATIONCHANGE`(창 이동·스크롤·캐럿마다 발동! 단, 모니터 2대 이상이고 보조 독/열린 창만 보기가 켜졌을 때만 설치 `:124`) → `EVENT_SYSTEM_MOVESIZEEND` + `EVENT_OBJECT_CREATE/DESTROY`로 축소.
  4. `dock/TopBar.cpp:74,187`: 700ms마다 UI 스레드에서 동기 `SendMessageTimeoutW(WM_IME_CONTROL, 20ms)` 호출 + `concealed` 타이머 미정지 → `EVENT_SYSTEM_FOREGROUND` + `WM_INPUTLANGCHANGE` + 워커 조회, 숨김 시 정지.
  5. `custom/InputIndicator.cpp:90-105`: 영구 250ms 스레드 폴링 → 동일 IME 이벤트 통합.
  6. `desktop/FullscreenMedia.cpp:110,636`: 500ms 무조건 풀스크린 리페인트(`DrawTodo`/`DrawDual` 매 0.5초 디스크 읽기!) + `Rise`/`Step` 이중 `Paint()` → 분 변경·상태 변경 시만 리페인트 + 단일 스텝.
  7. `desktop/DesktopWidgets.cpp:69-73,272-276` & `WidgetTiles.cpp:135`: 아날로그 시계 1Hz 전체 리페인트(AC 전원일 때만) + 블러 재계산. 데스크톱이 가려지면 `Live()` 목록(system, network, gauges, power-list, care, storage, clock-analog)은 이미 그리기를 건너뛰므로, 남은 일은 목록 밖 종류(`clock-digital` 등)도 가려질 때 멈추는 것 + 블러 캐시.
  8. `custom/LiveSources.cpp:746-1277`: 1s `settings.json` 재파싱 + UIA 트리 탐색(작업표시줄 `Shell_TrayWnd` 최대 200개는 3s마다 무조건 `:864`; Discord 최대 2000개는 통화 중에만 2s마다 `:875`; Claude 최대 600개는 `LiveClaude`가 켜지고 창이 있을 때만 3s마다 `:894-900`) → 메모리 캐시된 설정 + 프로세스 활성 시/옵트인 시에만 이벤트 기반 조회.
  9. `shell/AppControl.cpp:29`: 1.5s 영구 `Maintain()` → 쉘 이벤트 기반 + 저빈도 검증.

- **프레임당 핫패스 제거 (CPU/GPU 과부하 즉시 해소)**:
  - `launcher/BudsPopup.cpp:252,260`: 애니메이션 매 프레임(60~240Hz) GDI `readability::At` 화면 캡처 → 열림 시 1회 샘플링.
  - `launcher/DetailPanel.cpp:765`: `SolidPlate()` 매 프레임 `settings.json` 읽기 + `DrawWash` 매 프레임 `GaussianBlur` 생성 → 캐시.
  - `launcher/Overview.cpp:457`: 매 프레임 데스크톱 BGRA → 신규 `ID2D1Bitmap` 업로드 → 1회 업로드 재사용.
  - `launcher/LaunchBloom.cpp:166`: 최대 6초 대기 동안 매 VSync 전체화면 `Membrane` + 4 그라디언트 + `SetGlassOutline` 재빌드 → 시트 레이어 1회 캐시, 11px 오브만 합성.
  - `launcher/SearchPanel.cpp:322,136-262`: 매 스크롤/캐럿 깜빡임마다 O(N²) `LayoutCards` + `vector::insert(begin)` + `IDWriteTextLayout` 생성 → 검색 결과/폭 변경 시만 계산.
  - `desktop/MediaFlight.cpp:269,302,331,409`: 비행 1회당 UI 스레드 3× `DwmFlush` + CPU 밉맵 생성(프레임당 아님), 프레임당은 2px 행마다 `DrawBitmap` 약 540~1,080회(`:409-425`) → GPU D2D/DComp 텍스처 + 단일 변환 드로우.
  - `launcher/QuickPanel.cpp:620`, `island/IslandMac.cpp:297`, `settings/IconStudio.cpp:262`, `ui/Refraction.cpp:188`: 매 프레임 GPU 비트맵 업로드/래스터화 → 버전 키 캐싱.
  - `desktop/WidgetPresent.cpp:170-188`: 매 `Paint()`마다 `CLSID_D2D1GaussianBlur` 재실행 → 위치/배경 변경 시만 1회 블러 캐싱.
  - `launcher/TileDrag.cpp:273-294`: `AppDrawer` 드래그 중 정지 상태에서도 매 VSync 스핀 → 가장자리 스크롤 존 진입 시만 틱.

- **Win32 `SetWindowPos` → DirectComposition GPU 비주얼 애니메이션 전환**:
  - `DockAutoHide.cpp:166` (프레임당 3개 HWND `SetWindowPos` 이동), `NoticeBanners.cpp:489`, `BudsPopup.cpp:317`, `Rubber.h:95`, `WindowDrop.cpp:187`(외부 창 180ms 프레임당 리사이즈) → DComp `Visual::SetOffsetX/Y`, `SetScale`, `SetOpacity` 및 GPU 컴포지션으로 전환해 DWM 트리 동기화 지터 제거.

---

## 6. 기존 코드 위험성 전수 제거 (Security, Safety, Concurrency, Recovery)

### 6.1 P0 — 보안 및 권한 경계 취약점 (5건)

| # | 위치 (`file:line`) | 위험 내용 | Rust 해결책 |
| --- | --- | --- | --- |
| 1 | `shell/AdminSupport.cpp:80-88,225-248,293` | ① 상승된 헬퍼가 `MSGFLT_ALLOW`로 모든 비권한 프로세스의 `kActivate`/`kMinimize`/`kQuit` 허용; ② 상승 `WH_KEYBOARD_LL`이 `FindWindowW` 검증 없이 임의 스쿼터 창에 상승 키스트로크 전달(`answer & 2` 시 모든 키 탈취 가능!); ③ 훅 내 동기 `SendMessageTimeoutW(80ms)`; ④ SID 접두사 비교 및 `taskkill` PID 재사용 | `otb-helper`: **SID DACL이 적용된 Named Pipe** + `GetNamedPipeClientProcessId` + 서명/이미지 경로 검증 + `CreateProcess` 기반 안전 종료; 키 전달 시 수신 창 PID/클래스/서명 검증 및 비동기 큐 사용 |
| 2 | `shell/Maintenance.cpp:50-52,126` | 사용자 쓰기 가능 `%LOCALAPPDATA%\OneTaskBar\App\Native\Register-Identity.ps1`를 `runas` 상승 실행(로컬 권한 상승 백터) | 관리자 전용 ACL 경로(`Program Files`) 배치 또는 외부 `.ps1` 없이 Rust에서 직접 WinRT/COM 패키지 등록 API 호출 |
| 3 | `system/SoftwareUpdate.cpp:117,168,260` + `Maintenance.cpp:88-100` | SHA-256 검증 후 `CreateProcessW` 사이 TOCTOU 창(실제 위험). 부수 사항: hex를 엄격 검증하지 않음(64자 + 해시 일치를 요구하므로 무해), 리다이렉트 정책을 명시하지 않고 WinHTTP 기본값(HTTPS→HTTP 금지)에 의존 | `FILE_SHARE_READ` 공유 쓰기 차단 파일 핸들을 연 채로 스트리밍 해시 검증(`sha2` + strict hex) 후 실행; `WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP` 강제 |
| 4 | `settings/IconStudio.cpp:191,339-347` | `imageName`을 길이(`size()==68`)로만 검증 — 값이 사용자 자신의 `icons.json`에서 오고 표시용 로드에만 쓰여 권한 경계는 넘지 않으므로 P0가 아니라 강화 항목. 16MB/8192px 제한을 전체 디코드(`:339`) 이후(`:344`)에 검사(256MB+ OOM 위험)는 실제 문제 | `^[0-9a-f]{64}\.png$` 정규 검증 + `canonicalize` + 디코드 전 메타데이터 크기/해상도 검사 |
| 5 | `system/WifiScan.cpp:194-210` | `SecureZeroMemory`가 `xml`만 지우고 `key`·`password` 문자열이 힙에 평문 잔존 | `zeroize::Zeroizing<String>` 전면 적용 |

### 6.2 P0 — 메모리 안전성 / UAF / 버퍼오버플로 / UB / 데드락 (18건 검토, 유효 16건)

> 코드 대조 결과 #5·#10은 결함이 아니어서 제외했고, #7·#8·#13·#14·#17·#18은 실제 코드에 맞게 수위를 낮췄다. 번호는 기존 참조를 위해 유지한다.

| # | 위치 (`file:line`) | 버그 / UB 유형 | Rust 해결책 |
| --- | --- | --- | --- |
| 1 | `dock/Dock.h:33,317`, `Dock.cpp:1091,1765..1818` | `StatusPart::kMediaLead = 10`이 `ButtonPress statusPress[10]`의 인덱스로 쓰임 → 미디어 캡슐이 상태 필 안에 있을 때(`lead > 0`, `:319`) 그 영역을 호버/누르면 **배열 끝 1칸 밖 접근(버퍼 오버플로)**. Rust 이전과 무관하게 현행 C++에서 배열을 11칸으로 늘려 먼저 고칠 것 | `enum StatusPart` + `EnumMap` / `[ButtonPress; StatusPart::COUNT]` 타입 안전 인덱싱 |
| 2 | `dock/FullscreenBand.h:13-33`, `.cpp:62` | 소멸자 부재 → `Show` 후 약 0.22초(스텝 수명) 안에 `Hide()` 없이 파괴되면 `FrameClock` 람다 UAF (`Hide()`는 스텝을 멈춤 `:83`) | `Drop` 시 `SlotMap` 핸들 자동 취소 |
| 3 | `launcher/NoticePanel.cpp:90-94` + `NoticeSwipe.cpp:82`; `ActivityChips.cpp:190-196` | `~NoticePanel` `Stop(&swipe)` 누락, `~ActivityChips` `Stop(&revealFrames)` 누락 → **UAF** | `AnimHandle` RAII 가드(소멸 시 자동 해제, 누락 원천 불가능) |
| 4 | `settings/SettingsActions.cpp:43,65,152,167,175,203` | 6개 detached 스레드가 raw `SettingsWindow*` 캡처(180s `RemoveClassic` 포함) → **UAF** + 미검사 `CoInitializeEx` | `Weak` 핸들 / 세대 토큰 기반 채널 메시지 전송 |
| 5 | `settings/IconStudio.h:50`, `.cpp:130` | **(제외 — 결함 아님)** `~Surface`가 `DestroyWindow` 전에 `message = nullptr`와 `GWLP_USERDATA = 0`을 먼저 수행하므로(`gfx/Surface.cpp:81-94`) 파괴 중 메시지가 소유자에 도달하지 않는다 | 동일 불변식(콜백 해제 → 창 파괴 순서)을 Rust `Surface::drop`에서도 유지 |
| 6 | `desktop/WidgetEditing.cpp:222-273` | 모달 `glass_menu::Run()` 중 `Rebuild()` 발생 시 `Widget&` 참조 무효화 **UAF** | ID 기반(`WidgetId`) 조회로 변경(모달 전후 참조 비유지) |
| 7 | `ui/TouchInput.cpp:55-77,114,165` | 동기 `SendMessageW`가 창 파괴 콜백을 유발하면 반환 직후 `this` UAF (좌표는 `ScreenToClient` 변환 후 전달되고 Win32 마우스 메시지가 원래 16비트 부호 좌표라 절단 문제는 아님) | 지연 이벤트 큐(`VecDeque<PointerEvent>`) |
| 8 | `launcher/SearchPanel.cpp:459-472`; `settings/SettingsPages.cpp:184,817,838,871,1018` | 경계 미검사 벡터/문자열 인덱싱 — 인덱스가 같은 컨테이너로 만든 히트테스트 id·피커에서 오므로 현재 확인된 범위 밖 경로는 없음(오래된 id에 대한 방어 부재, P1 강화 항목) | `.get()` 슬라이스/Enum 매핑으로 패닉·OOB 원천 제거 |
| 9 | `custom/CrashLog.cpp:17-92` | `SIGABRT`/SEH 내 힙 할당, Loader Lock, `_wfopen`, `RSP` 무검증 역참조 UB, ASCII 경로 절단 | 크래시 시 인프로세스 힙/CRT 미사용 — `otb-guard-bin`이 `MiniDumpWriteDump`로 **out-of-process 덤프** 생성 |
| 10 | `custom/LiveSources.cpp:95,102` | **(제외 — 결함 아님)** `replace(find(L"%t"))`에 `npos` 검사는 없지만 `loc::Say`가 돌려주는 네 리터럴 모두 `%t`를 포함해 `npos`가 나올 수 없다 | 안전한 `str::replace("%t", ...)` |
| 11 | `gfx/BackdropEffect.cpp:165-169` | 스택 `float matrix[20]` 원시 포인터 탈출 위험 + 수동 `new`/`Release` | `windows::UI::Composition` 공식 빌더 사용(커스텀 COM 클래스 삭제) |
| 12 | `system/MediaSession.cpp:547-559`, `NotificationFeed.cpp:360-367`, `Radios.cpp:134-141` | `shared->gate` 뮤텍스 보유 상태에서 WinRT `remove_*` 호출 → **AB-BA 데드락** | 락 해제 후 이벤트 토큰 `remove_*` 실행 |
| 13 | `MediaSession.cpp`(9), `NotificationFeed.cpp`(11), `Radios.cpp`(2), `gfx/WinComp.cpp:103,120`, 12곳 `ID2D1Bitmap1**` | QI 없는 `reinterpret_cast` 22곳(WinRT ABI가 타입을 고정한 out-param이라 알려진 UB는 아님)과 `ID2D1Bitmap1**` 캐스트 12곳 — 타입 안전성 부채. 익명 네임스페이스 COM의 GCC devirtualization 문제는 미검증 | `windows` crate `cast::<T>()` / `Interface` 트레이트로 100% 컴파일타임 검증 |
| 14 | `custom/LiveSources.cpp:326`, `system/YouTubeArtwork.cpp:146-150`(잠김 시 폴백만) | 실행 중인 브라우저 SQLite DB를 `?mode=ro&nolock=1`로 직접 읽음 — 읽기 전용이라 브라우저 파일은 손상되지 않지만 쓰기 도중의 불일치 스냅샷을 읽어 질의 오류·낡은 행이 나올 수 있음. (`NotificationActivation.cpp:173`은 일반 잠금 + `busy` 30ms의 읽기 전용 오픈이라 해당 없음) | 심각도는 낮지만 Chrome/Edge가 쓰는 도중 읽으면 드물게 `SQLITE_CORRUPT`·찢어진 읽기가 나므로 대책은 유지: 임시 스냅샷 파일 복사(크기 제한·재시도) 후 읽기 전용 오픈, 실패하면 그 회차는 조용히 건너뜀 |
| 15 | `main.cpp:433-748,894,1721-1772`, `GlassMenu.cpp:48`, `DockLook.cpp:27`, `Glyphs.cpp:19`, `Text.cpp:32`, `SettingsArt.cpp:144`, `FramePacer.cpp:28` | `RoUninitialize()` 이후 static COM 소멸 크래시, 13개 테스트 분기(`main.cpp:439-746`) `Compositor::Release()` 누락, `main.cpp` 소멸 순서 UAF | **전역 static COM 0개 원칙** + 단일 `AppRuntime` RAII `Drop` 순서 엄격 보장 |
| 16 | `custom/LiveSources.cpp:1089,1518,1642` | 무잠금 `static unique_ptr<DoNotDisturb> quiet` 레이스 + UI 스레드 `CoInitializeEx(MTA)` + 종료 시 UIA `worker.join()` 무한 행 | 단일 `otb-system` DND/Audio 서비스 + 타임아웃/취소 가능 워커 |
| 17 | `custom/Power.cpp:157,203,224`, `InputIndicator.cpp:92`, `shell/Icons.cpp:54,156,280,293`, `DeviceLevels.cpp:175`, `NotificationImages.cpp:219`, `PowerMode.cpp:37`, `Weather.cpp:294`, `ui/Draw.cpp:78` | detached 스레드 종료 UAF, 무잠금 `static` 맵·셋 레이스, `nvidia-smi` 파이프를 `Wait`(2.5s) 후 `Read`해 파이프가 차면 워커가 2.5초 멈추고 출력을 잃음(데드락은 아님), `Wic()` STA→MTA 위반(미검증), 캐시 안 된 썸네일마다 상한 없이 스레드 생성(`Icons.cpp:293`) | 공유 바운드 워커 풀 + `CancellationToken` + 워커 전용 WIC 팩토리 + `Read` 후 `Wait` |
| 18 | `ui/OutsideClick.h:13-59`, `LauncherPanel.cpp:24`, `NowBar.cpp:36`, `ActivityChips.cpp:44`, `Switcher.cpp:19`, `DockOverflow.cpp:21`, `TrayPanel.cpp:28`, `Island.cpp:28` | `OutsideClick`의 복사/이동 미삭제 + `keep` 콜백이 arm/disarm하면 반복 중 목록 변경. 7개 모듈은 각자 파일-로컬 `hooked` 포인터와 자체 훅을 중복 구현(모듈 간 덮어쓰기는 없고, 같은 클래스의 인스턴스가 둘 이상일 때만 충돌 가능) | `otb-widgets::OutsideClickManager` 단일 스냅샷 디스패처 + RAII 등록 토큰 |

**FFI 규칙 — `#[implement]` COM 콜백의 값 인자**: `#[implement]`로 COM 콜백을 구현하기 전에, 생성된 `*_Vtbl::new` shim에서 값으로 받는 인자 중 `Drop`이 있는 타입(`VARIANT`, `PROPVARIANT`, `BSTR`, 인터페이스 등)이 있는지 확인한다. shim이 그 값을 drop해서, 호출자가 소유한 `[in]` 값을 한 번 더 해제한다. 있으면 그 콜백은 쓰지 않거나, 인자가 힙 값을 갖지 않는 경우(예: 스칼라 속성만 감시)로 제한하고 회귀 테스트로 고정한다. 받은 값을 `VT_EMPTY`로 덮어쓰는 우회는 공유 참조를 수정하는 UB라 쓰지 않는다. 확인 방법: `rg 'unsafe extern "system" fn <Method>' windows-0.62*/src/Windows`로 시그니처의 값 인자 타입을 찾고, 그 타입이 `windows/src/extensions`에서 `impl Drop`을 갖는지 본다. 사례: `IUIAutomationPropertyChangedEventHandler`의 `VARIANT newValue` 때문에 BoundingRectangle(SAFEARRAY)과 Name(BSTR)이 이중 해제되어, 자동 숨김 작업 표시줄이 올라올 때 `STATUS_HEAP_CORRUPTION`이 났다(58adbda에서 IsOffscreen만 감시하도록 수정, `watched_properties_carry_no_heap_values`). 점검한 다른 `#[implement]` 다섯 곳(`otb-gfx` backdrop·wincomp, `otb-system` audio의 `IAudioEndpointVolumeCallback`·`IMMNotificationClient`, UIA 구조 이벤트)에는 Drop이 있는 값 인자가 없다.

### 6.3 P1 — 크래시 복구, 데이터 무결성, 로캘·멀티모니터·세부 버그 (16건+)

- **트랜잭션 크래시 복구 (`otb-guard`)**:
  - `OsdGate.cpp:85` / `ToastGate.cpp:86` 비원자 `_wfopen` 리스 → `write -> sync_all -> rename` 원자 리스.
  - `ToastGate.cpp:40` / `NotificationCenterRoute.cpp:38,106` 한국어/영어 창 제목 하드코딩(`"새 알림"`, `"Notification Center"`) → 프로세스/클래스/Band/UIA `AutomationId` 기반 로캘 독립 식별(일본어·중국어·다국어 Windows 지원).
  - `Takeover.cpp:276` (`--replace` 없이 재시작 시 태스크바 복구 누락), `Dock`/`TopBar`/`Island` `ABM_NEW` 앱바 누수, `custom/Look.cpp` 타사 브라우저 창 속성 변경 무복구, `MediaFlight` DWM 전환 비활성 리스(PID+CreationTime 검증) → 모두 `otb-guard` 통합 리스 레지스트리로 편입.
- **데이터 무결성 & IPC**:
  - `shell/DataStore.cpp:57-109`: 임시 파일 + `ReplaceFileW`/`MoveFileExW(MOVEFILE_WRITE_THROUGH)` 원자 교체와 재시도·백업 복원은 **이미 있다**. 빠진 것은 RMW 크로스스레드/프로세스 뮤텍스와 교체 전 임시 파일 `FlushFileBuffers`(`sync_all`)이며, 이중 파일 읽기 제거를 함께 한다.
  - `shell/LogonTask.cpp:126`: 단일 태스크명 `OneTaskBar.Native.Once` 충돌 → 고유 태스크명(UUID/PID). (`:28`의 256B `TokenUser` 버퍼는 `TOKEN_USER` + 최대 SID 68B보다 충분히 커서 문제 아님)
  - `shell/OutsideRun.cpp:16`: 예측 가능 이벤트명·`ASFW_ANY` 제한.
- **검수된 기능·로캘·멀티모니터 버그 일괄 수정**:
  - `QuickPanel.cpp:592`: `appsKey`가 모든 `DrawSlider` 호출(밝기 포함)에서 초기화돼, 볼륨 뒤에 밝기 슬라이더가 그려지는 배치에서 소실되는 버그 수정.
  - `FullscreenTiles.cpp:372`: 드래그 재정렬 `std::swap` → `slice::rotate_*` 이동으로 수정.
  - `ClipboardPanel.cpp:53`: `bool open = true;` 하드코딩 제거(실제 `OpenClipboard` 성공 시만 읽기/닫기, 비동기 포커스 확인 후 붙여넣기, 종료 시 리스너/훅 해제).
  - `activity/ClockApp.cpp:38,53`: `kUInt32` 부호 확장 오류 및 `4096B / 64개` 상한 제거 + 파일 `mtime` 변경 시에만 하이브 마운트.
  - `Dock.cpp:400` (`GetMonitorInfoW` 실패 체크), `DockAutoHide.cpp:94` (세로/Dex 자동숨김 영역 계산 수정), `WindowDrop.cpp:115` (모니터 이동 시 취소 힌트 재배치), `WindowPreview.cpp:59` (`kRebuildTimer` 해제 누락으로 닫힌 프리뷰 재오픈 수정), `TrayPanel.cpp:171` (`kClickTimer` 해제 누락 수정).
  - `LauncherPanel` 계열 4개 패널(`QuickPanel`, `DetailPanel`, `CalendarPanel`, `NoticePanel`)의 `DockMonitor()` → `PanelMonitor()` 통일 + `FluidUnfold`/`TileDrag`/`NoticeBanners`/`BudsPopup`/`Switcher` `UseMonitorDpi` 적용.
  - `WidgetSelection.cpp:168` (크로스-DPI 그룹 드래그 왜곡 수정), `WidgetScreens.cpp:53` (빈 `screens` OOB 가드), `DesktopWidgets.cpp:153,368` (스팬 숫자 검증 + `WM_DESTROY` 유저데이터 초기화), `WidgetExtraTiles.cpp:389` (사진 폴더 동기 워킹 → 워커 스레드 이관).
  - `SearchData.cpp:197,235,116` (`FOLDERID_Downloads` 사용, `std::wregex` URL 판정 → 선형 URL 파서(패턴이 앵커·리터럴 `.` 구분이라 ReDoS는 아니고 느림·로캘 의존이 문제), `i64` 틱), `SearchText.cpp:182,263` (C-로캘 `towlower` → 유니코드 케이스 폴딩 + 로드 시 1회 사전 폴딩), `WindowsIndex.cpp:97-118` (이미 UI 스레드 밖 + 취소 플래그가 있음; ADO `Execute` 자체가 최대 2s 동안 중단 불가인 점만 개선).
  - `IconStudio.cpp:438-474` (라이브 스왑체인 9회 프레젠트 제거 → 오프스크린 전용 ICO 인코딩 및 실패 프레임 거부), `SettingsWindow.cpp:622` (Enter 이중 commit 방지), `core/Json.cpp:49,119,281` (C-로캘 의존·`nan/inf` 문제 → `serde_json`), `core/Log.cpp:32,50` (64KB 스택 버퍼·무제한 로그 → `tracing`), `BudsWatcher.cpp:129` (`dbch_size` 검증), `SoundFile.cpp:15` (MCI 누수 → WASAPI/`rodio`), `BudsModel` vs `DeviceLevels.cpp:35` (한국어 `"버즈"` 누락 통일), `NoticePanel` `FrontChanged` 동기 `OpenProcess`/디스크 쓰기 워커 이관, 모든 ABA 원시 포인터 비교(`toneOf`, `logos`, `paletteOf`, `ID2D1Device*`, `ID2D1DeviceContext*`, `HWND`) → `DeviceGeneration`·`Arc`·`(HWND, pid, start_time)` 키로 교체.

---

## 7. 과한 코드 및 미사용(Dead) 코드 전수 정리·삭제 목록

### 7.1 프로덕션 바이너리에서 분리/제거할 테스트·프로브 코드 (~4,700줄 → `crates/otb-qa`)

현재 `native/CMakeLists.txt:25`의 `file(GLOB_RECURSE SOURCES ... src/*.cpp)`로 인해 아래 코드가 배포용 `OneTaskBarNative.exe`에 무조건 컴파일된다. Rust에서는 전부 `crates/otb-qa` 또는 `#[cfg(test)]`로 격리해 프로덕션 바이너리에서 100% 제외한다.

- **전용 Check / Probe 파일 21개 (~3,789줄)**:
  - 루트: `PanelProbe.h` (53L), `PanelProbe.cpp` (1,093L)
  - `desktop/`: `WidgetChecks.cpp` (224L), `WidgetBudsChecks.cpp` (107L)
  - `dock/`: `PinnedTrayChecks.cpp` (347L), `TopBarArtworkChecks.cpp` (145L), `TopBarPowerChecks.cpp` (189L)
  - `launcher/`: `BudsPopupChecks.cpp` (132L), `NoticeChecks.cpp` (48L), `StartMenuChecks.cpp` (95L)
  - `settings/`: `ServiceChecks.cpp` (81L), `SettingsChecks.h/.cpp` (271L), `SettingsMotionChecks.cpp` (148L), `SettingsNavigationChecks.cpp` (95L), `SettingsProbe.h/.cpp` (187L), `SettingsWindowChecks.cpp` (134L)
  - `ui/`: `IconShapeChecks.cpp` (232L), `TouchChecks.h/.cpp` (205L)
- **프로덕션 파일 내부 테스트·프로브 코드 (~900줄+)**:
  - `main.cpp:95-248, 349-811, 854-885, 1691-1702` (~650줄 CLI 테스트/프로브 분기 및 `RunProbe`/`RunDockProbe`)
  - `settings/SettingsWindow.cpp:170-324` (`ProbePage`, `ProbeControls` 155줄 — 이미 `BuildSections()` 순서와 어긋난 고장 코드) + `SettingsPaint.cpp:10-23` (`PaintStats`/`MadePaint*`) + `SettingsModel.h:108-109`
  - `dock/`: `DockDisplays.cpp:238-281`, `DockSides.cpp:223-236`, `DockDrag.cpp:171-185`, `DockOverflowRow.cpp:53-59`, `TopBar.cpp:497-510`, `WindowPreview.cpp:70-76`, 각 헤더 `friend class PinnedTrayChecks`
  - `island/`: `Island.cpp:403-414` (`ProbeMedia`), `Island.h:49` (`ProbeSwitch`)
  - `activity/`: `Activities.cpp:339-350,509-578`, `ClockApp.cpp:139-166` (`WriteSample`)
  - `launcher/`: `ActivityChips.cpp:168-181`, `StartMenu.h:32-41`, `AppDrawer.h:31-35`, `QuickPanel.h:35,49-51`, `DetailPanel.h:34-41`, `NoticePanel.h:38,48-54`, `NoticeBanners.h:42`, `BudsPopup.h:37-38`, `NowBar.h:106`, `Overview.h:36`, `Switcher.h:36`, `LaunchBloom.h:22`, `TileDrag.h:50`
  - `desktop/` & `custom/`: `WidgetEditing.cpp:456-520`, `FullscreenTiles.cpp:480-518`, `DesktopWidgets.h:33..104`, `MediaFlight.h:62,67`, `LiveSources.cpp:594-625,1189-1253,1324-1325` (`NowBarDummy` — 프로브 전용이 아니라 설정 슬라이더 "테스트용 더미 Now Bar"(`SettingsPages.cpp:572`)로 사용자에게 노출된 기능이므로, 제거 시 슬라이더도 함께 지우고 릴리스 노트에 적는다)
  - `ui/` & `gfx/`: `MediaCard.cpp:583-609`, `Loc.cpp:168-189`, `BackdropEffect.cpp:195-197`

### 7.2 확인된 미사용(Dead) 코드·파일·심볼 전수 삭제 목록

| 파일:라인 | 심볼 / 코드 | 사유 (삭제 대상) |
| --- | --- | --- |
| 루트 `QuickWidgetChecks.cs` | 0바이트 빈 파일 | 커밋 `aa3562a`에서 빈 채로 추가된 고아 파일(실제 클래스는 `src/QuickWidgetChecks.cs`) → 즉시 삭제 |
| `ui/TileOptics.cpp:49-73,100-151` | `Tile`, `LiquidEdge`, `TileShadow`, `Flare`, `kFlareSeconds` | 외부 호출자 0건 (153줄 중 ~120줄 완전 데드) |
| `ui/Material.cpp:38-64` | `FluidEdge`, `Light` | 헤더 미선언, 호출자 0건 |
| `ui/FluidLook.cpp:118,181-187,195-215` | `Hollow`, `Morph(..., hide=true)` 분기, 미사용 `middle` | 호출자 0건 |
| `ui/Style.h:21`, `Style.cpp:132` | `style::FluidPace()`, 동일 양항 삼항식 `fluid ? 1.35f : 1.35f` | 호출자 0건 / 무의미한 분기 |
| `gfx/WinComp.h:60-63`, `Surface.cpp:142` | `ICompositionPathGeometry`, `auto interop = ...` | 호출자 0건 / 미사용 변수 |
| `PanelProbe.cpp:165-169`, `TextField.cpp:175,224` | `RunBudsProbe`, `before` 변수 | 호출자 0건 / 미사용 변수 |
| `dock/Dock.cpp:24,30,96,119,123,132,545..1012,1869,1904,1911` | `White`, `Hex`, `TextWidth`, `DrawBattery`, `quickTaken`/`clockTaken` 죽은 분기, 중복 `#include`, 이중 `style::Reload()`, 이중 `Refresh()+Draw*()` | 완전 미사용 / 중복 실행 제거 |
| `island/IslandSquircle.cpp:104` | `TileColour(kind)` | 1줄 패스스루 |
| `launcher/StartMenu.cpp:198-199` | `CreateSolidColorBrush(material::Text(), ...)` | 매 프레임 생성 후 미사용! |
| `launcher/NowBar.cpp:146,164-168` | `name` 변수, `TextWidth(...)` 계산 후 `(void)textWidth` 폐기 | 매 `FitAlone()`마다 DirectWrite 레이아웃 낭비 |
| `launcher/ActivityChips.h:177`, `.cpp:1249,1289` | `custom::Rubber rubber;`, `(void)red;` | 미사용 멤버 / 변수 |
| `launcher/QuickPanel.h:97,160`, `.cpp:492,790-791` | `kPickClose`, `bool probing = false`, `tall ? rect.top : rect.top` | 발생처 없는 ID(+ 죽은 핸들러 분기 `:790` 동시 삭제)/읽기 없는 플래그/동일 삼항식 |
| `launcher/Overview.h:79`, `LauncherField.h:33`, `FluidUnfold.cpp:79` | `strip`, `scrollStrip`, `owner`, `base` | 미사용 멤버/지역 변수 |
| `launcher/DetailPanel.cpp:110-111,359` | `"집중 타이머"`, `"디스플레이"` 미이관 스텁 분기 | 도달·사용 정리 |
| `launcher/{NoticePanel:834, NowBar:1021}` | `case AudioWatcher::kVolumeMessage: return true;` | 볼륨 이벤트를 버리기 위해 풀 `AudioWatcher` 생성(공유 서비스로 대체) |
| `custom/ClipboardPanel.cpp:4,82-100` | `#include <mutex>`, `ReadNow()` | 호출자 0건 |
| `custom/FirstRun.h:23`, `.cpp:39-40,80,103,144` | `EnableApprovalMode()`, `approvalAsked`, `note`, `rebootPending` | 호출자 0건 / 항상 거짓·빈 분기 |
| `custom/LiveSources.cpp:106-117,1201` | `BudsLevels()`, `GetWindowsDirectoryW` | 더미 전용 / 결과 완전 미사용 |
| `desktop/WidgetClockTiles.cpp:198-200` | `Com<ID2D1SolidColorBrush> ink` | 생성 후 미사용 |
| `shell/DataStore.cpp:243`, `Maintenance.cpp:85` | `data::SetStatusItem`, `maintenance::CanInstallUpdate` | 호출자 0건 |
| `settings/SettingsPages.cpp:414..1108` | 영구 숨김 `install` 블록(`visible = false`), 죽은 `"미구현 기능"` `Gather` 라우터, 미표시 슬라이더 `detail` 8건, 미사용 `Chips::bottom` 2건, 중복 `ShowNowBar` | 죽은 UI/설정 라우터 제거 |
| `settings/SettingsModel.h:56`, `SettingsLayout.h:7`, `SettingsArt.cpp:67`, `IconStudio.cpp:532` | `int field = -1`, `kCard = 30`, `fluidUi ? 12 : 12`, `WM_TIMER` → `Render()` 핸들러 | 미사용 필드/상수. `WM_TIMER` 핸들러는 비어 있지 않음: IconStudio 자체 `SetTimer`는 없지만 `Surface` 리샘플 타이머(`gfx/Surface.cpp:171`)가 도달하는지 확인한 뒤 삭제 |
| `search/SearchData.cpp:61-68`, `SearchText.cpp:167,172` | `Escape()`, 중복 별칭(`"파워쉘"`, `"왓츠앱"`) | 미사용 함수 / 중복 단어 |
| `ui/BudsSymbol.cpp:4-5`, `ui/GlassMenu.cpp:95-103` | 미사용 `<regex>/<cwctype>`, 이미 링크된 `shcore` 동적 `GetProcAddress` | 불필요 헤더/로딩 제거 |

### 7.3 과한 보일러플레이트 및 중복 코드 통합 목록

1. **수동 WinRT/COM/JSON/Regex 제거**:
   - `system/WinRt.h`, `gfx/WinComp.h/.cpp`, `gfx/BackdropEffect::Effect`, `native/tools/PinterfaceIid.ps1`, `core/Com.h`, `core/Json.*` → `windows` + `serde_json`.
   - `ui/OutputKind.h` (`Hud.cpp`·`QuickPanel.cpp` 2개 TU가 인클루드; `static` `wregex` 3개는 프로세스당 1회만 생성되므로 비용은 `<regex>` 컴파일 시간·코드 크기), `custom/Widgets.cpp:8-24` (호출마다 정규식 8개 재컴파일), `launcher/BudsPopup.cpp:48` (알림마다 정규식 2개 재컴파일) → 단순 대소문자 무시 부분문자열 매칭으로 전면 교체.
2. **중복 UI·모션·유틸리티 통합**:
   - `NowBar` ↔ `ActivityChips` 10개 엔진(`Smooth`, `FluidPourSpring`, `FrameCoalescer`, `ProgressRing`, `StackDots`, `FluidFoldOrb`, `LeaveTween`, 마키, `OutsideClick`, 16개 콜백 글루).
   - `StartMenu` ↔ `AppDrawer` 폴더/드래그 호스트(`FolderGridHost`), `StartMenu` ↔ `QuickPanel` `PowerMenu`.
   - `SearchPanel` ↔ `LauncherField` 검색바, `AppDrawer` ↔ `SearchPanel` `SmoothScroller`.
   - `Dock` ↔ `DockSides` 상태바 렌더러, `Dock` ↔ `TopBar` 화면 휘도 샘플러(`adaptive_ink.rs`).
   - `SettingsBlocks` ↔ `IconStudio` ↔ `ui/PillSlider` 슬라이더(3중복) · 스위치(2중복) · `ScrollView`(2중복) · `DropDown`/`GlassMenu`(2중복).
   - `WidgetCatalog` ↔ `FullscreenTiles::FullscreenFamilies`, `AppPicker` ↔ `FullscreenCorners` 앱 피커.
   - `SystemDark`/`WindowsDark`, `KnownFolder` 2종, `PaintCache` vs `draw::Label`/`SettingsPaint`, `Argb()`(파일-로컬 정의 16곳, 시그니처가 다른 2곳 포함 시 18곳), 선형 그라디언트 헬퍼(`Linear()` 2곳 + `Gradient()` 2곳), `HitTest`(5곳), `TME_LEAVE`(4곳), 수동 `WH_MOUSE_LL`(바깥 클릭 훅 7곳 + `GlassMenu.cpp:336` → 이미 있는 `ui/OutsideClick.h` 헬퍼를 발전시킨 `OutsideClickManager` 1곳), 툴팁 생성(3곳), 배터리/AC 헬퍼(5곳).
3. **중복 설정 키 통합**:
   - `FluidSpeedPercent` (`Style.cpp:94`) + `FluidMotionSpeed` (`Style.cpp:107`) → 단일 키 `FluidMotionSpeed`로 통합(확정, 마이그레이션 규칙은 §5.1-2; 슬라이더가 2개에서 1개로 줄어드는 사용자 노출 변경이므로 릴리스 노트에 적는다).
   - `DockSolidBackground` + `DockBackgroundKind` (`SettingsPages.cpp:445-467`) → 단일 상태 모델로 동기화.

---

## 8. 레거시 C# (`src/`) 및 패키징·CI 정리 계획

레거시 C#(`src/` 392개 파일, 48,831줄)은 이미 `native/`로 대체되었으나, 아래 **4개 활성 결합 지점**을 먼저 분리한 뒤에야 안전하게 삭제할 수 있다.

1. **`.github/workflows/signed-candidate.yml` 전환**:
   - 현재 여전히 레거시 C#(`./Build.ps1 -SkipTests`, `dist/OneTaskBar.exe`, `tools/BuildInstaller.ps1`, `tools/signpath-*.xml`)을 빌드/서명함 → Rust 워크스페이스(`cargo build --release --workspace`) + `native/packaging/` 산출물 서명 워크플로우로 교체.
   - 네이티브 C++ CI인 `.github/workflows/windows-build.yml`(해시 고정 WinLibs 툴체인 → `Build-Native.ps1` → `Build-Package.ps1`, stable/beta 2채널)도 Rust 툴체인(버전 고정 `rust-toolchain.toml` + `Cargo.lock` `--locked`)으로 바꿔야 한다. 전환 기간에는 C++ 빌드와 Rust 빌드를 나란히 돌린다.
2. **`native/packaging/Build-Package.ps1:78-84`의 `tools/Setup.cs` 의존 분리**:
   - 현재 `.NET 4.0 csc.exe`로 루트 `tools/Setup.cs` (`/define:NATIVE_APP`)를 컴파일해 설치기를 생성함 → Rust 경량 네이티브 셋업 바이너리(`otb-setup`, 22번째 크레이트)로 교체(또는 `Build-Package.ps1` 독립화).
   - `Build-Package.ps1`은 그 밖에도 루트의 `Package.appxmanifest`, `OneTaskBar.manifest`, `LICENSE`, `THIRD_PARTY_NOTICES.txt`, `assets/*`(`:33-40,83`)를 패키지에 넣으므로 이 파일들은 레거시가 아니다 — 삭제 대상에서 제외하거나 `native/`(이후 Rust 워크스페이스)로 옮긴다.
3. **`native/tools/Make-LocTables.pl`의 `src/Loc*.cs` 스크래핑 종료**:
   - 현재 `src/LocEnglish.cs`, `src/LocJapanese.cs`, `src/LocChinese.cs`에서 번역 테이블을 추출해 `LocTables.cpp`를 생성함 → 중립 UTF-8 번역 파일(`assets/i18n/{ko,en,ja,zh}.json`)을 추출·동결해 단일 진실 원천(SSOT)으로 삼고 `otb-i18n`이 컴파일타임 `phf` 테이블로 내장.
4. **`Package.appxmanifest:3,7` 및 `data::CSharpRunning()` 연속성 유지**:
   - Windows 알림 아이덴티티 버전 플로어(`:3` `Identity Version`)와 기존 MSIX 앱 ID 매핑(`:7`의 `Id="Native"` → `Native\OneTaskBarNative.exe`)을 유지해 기존 사용자 알림 동의가 초기화되지 않게 한다. 실행 파일 이름을 바꾸면 이 엔트리도 함께 바꿔야 한다(§3.2 주의).
   - `data::CSharpRunning()`(`shell/DataStore.cpp:44`)은 exe 이름이 아니라 C# 앱의 뮤텍스 `Local\OneTaskBar.Desktop`을 본다. C# 앱이 사용자 PC에 남아 있을 수 있는 동안 이 뮤텍스 검사(C# 실행 중에는 C# 데이터 파일에 쓰지 않음)만 최소 호환용으로 남기고 정리한다.
5. **ARM64·x64 두 아키텍처 패키지 분리 (Phase 8)**:
   - 현재 `Package.appxmanifest`의 `ProcessorArchitecture="x64"` 단일 설정과 설치·서명 스크립트를 Phase 8에서 `aarch64-pc-windows-msvc`(ARM64)와 `x86_64-pc-windows-msvc`(x64) 두 패키지로 분리해 빌드·서명·배포한다. Phase 0~7 동안은 기존 매니페스트·설치 스크립트를 건드리지 않는다.

- **최종 정리 대상 (Phase 8 실행)**:
  - `src/` (392개 C# 파일), `Build.ps1`, `OneTaskBar.exe.config`, `Enable-Notifications.ps1`, `Read-Apps.ps1`, `Install.ps1`, `Uninstall.ps1`, `Uninstall.cmd`, `tools-package.py`, `QuickWidgetChecks.cs` (0B), 레거시 전용 `tools/*.{cs,ps1}` (`Guard.cs`, `BuildInstaller.ps1`, `Publish-Release.ps1`, `Test-UI.ps1` 등) — 별도 아카이브 태그 생성 후 삭제.
  - **삭제하면 안 되는 것**: `tools/Measure-Runtime.ps1`(`-Native` 모드로 네이티브 main+guard를 재며 §10 KPI 측정에 그대로 쓴다; 프로세스 이름 `OneTaskBarNative.exe`와 창 클래스 `OneTaskBar.Native.Control`이 박혀 있어 개명 시 함께 수정), `tools/Setup.cs`(`otb-setup` 대체 전까지), 루트 `OneTaskBar.manifest`·`Package.appxmanifest`·`assets/`·`LICENSE`·`THIRD_PARTY_NOTICES.txt`.
  - 루트 `AGENTS.md`는 아직 C#/WPF 앱 기준으로 쓰여 있으므로 Phase 8에서 `native/AGENTS.md`와 함께 Rust 워크스페이스 기준으로 다시 쓴다.
  - `native/tools/PinterfaceIid.ps1` — Rust `windows` crate 전환 시 불필요하므로 삭제.

---

## 9. 단계별 Rust 마이그레이션 및 리팩토링 로드맵 (Phase 0 ~ Phase 8)

모든 단계에서 기존 `%LOCALAPPDATA%\OneTaskBar\Data\*.json` 데이터 호환성을 100% 유지하며 수직 슬라이스(Vertical Slice) 단위로 검증한다.

| 단계 | 핵심 작업 내용 | 산출물 및 단계 완료 기준 |
| --- | --- | --- |
| **Phase 0**<br>기반 정비 & 기준선 고정 | 1. Cargo Workspace(`Cargo.toml`) 및 21개 크레이트 골격 생성<br>1-1. Rust와 무관한 현행 C++ 즉시 수정: `statusPress[10]` 오버플로(§6.2 #1)<br>2. 루트 0B `QuickWidgetChecks.cs` 삭제, 번역 데이터를 `assets/i18n/*.json`으로 분리<br>3. `otb-core`, `otb-i18n`, `otb-storage` 구현(기존 JSON 스키마 + 미등록 키 보존 + 원자적 `sync_all` + `ReplaceFileW`)<br>4. 현재 C++ A1A4 `Measure-Runtime.ps1` 수치·패널 스크린샷 기준선(`.qa-data/baseline`) 고정 | `cargo test -p otb-core -p otb-i18n -p otb-storage` 100% 통과, 기존 데이터 라운드트립 테스트 통과 |
| **Phase 1**<br>그래픽·연속곡률·애니메이션 코어 | 1. `otb-gfx`: `ComApartment` + `Device`(+generation 카운터), `windows::UI::Composition` `Compositor`/`BackdropEffect`, 숨김 후 백킹 해제·재바인딩 가능한 `Surface`(`CornerShape` 캐시 키 포함), `SlotMap FrameClock` + 비블로킹 `FramePacer`, 해석적 `Spring`/`KeySpline`/`Tween`/`ButtonPress`/`DockPress`<br>2. `otb-theme`: **단일 G2 연속곡률 엔진(`CornerShape::{ContinuousG2, Circle, Pill, IconSquircle}`)**, `RadiusToken`, `concentric()`, flush `stroke_g2_with_brush()`, `PaintCache`, `Material`/`FluidLook`(G2 멤브레인), `Glyphs`/`IconShape` 기하·캐시 계층<br>3. `otb-widgets`: `Text`(LRU), `TextField`, `GlassMenu`, `BatteryPill`, `PillSlider`, `ScrollView`, `Marquee`, 지연 큐 `TouchInput`, `OutsideClickManager` | G2 곡률/원형/필 기하 단위테스트 + 120Hz `FrameClock` 무할당·무지터 스모크 테스트 + G2 vs Circle 시각 샘플 검증 |
| **Phase 2**<br>OS/WinRT/보안/복구 백엔드 | 1. `otb-guard` + `otb-guard-bin`: 원자적 `WindowLease`, 로캘 독립 창 식별, `otb-guard-bin` out-of-process `MiniDumpWriteDump` 크래시 리포터<br>2. `otb-winrt`: `windows` crate 싱글턴 `MediaSession`, `NotificationFeed`/`Activation`/`Images`(G2 클립+반올림), `Radios`, `WallpaperPreset`, `Geolocator`<br>3. `otb-system`: 싱글턴 `Audio`/`Brightness`/`Wifi`/`DND`, 이벤트 기반 `PinnedTray`/`TrayIcons`, `BudsWatcher`, 안전한 `SoftwareUpdate`(핸들 유지 해시 검증), `WifiScan`(`zeroize`), `SoundFile`(WASAPI)<br>4. `otb-shell` + `otb-helper`: SID DACL + PID/경로 검증 Named Pipe `AdminHelper`, LRU `Icons`, `quick-xml` `PackageLogo`, `StartKey`<br>5. `otb-search` + `otb-activity`: 사전 폴딩 검색, `LiveSources` 7모듈 분해, `ClockApp` mtime 파서 | `otb-search` / `ClockApp` 단위테스트 + `AdminHelper` 스푸핑 차단 테스트 + `otb-guard` 크래시 복구 검증 + Idle 백그라운드 스레드/폴링 검증 |
| **Phase 3**<br>상시 서피스 (Dock, TopBar, Island) | 1. `otb-dock`: `Dock` + `DockSides` 통합, `statusPress[10]` 제거, 700ms 영구 리페인트·전역 `LOCATIONCHANGE`·700ms UI스레드 IME 블로킹 제거, 세로 독 진행바/`9+` 배지·TopBar 충전 높이·WindowPreview DWM G2 클립·DockOverflow G2 스크롤 클립·DComp 자동숨김 전환<br>   - 교체 모드 완료 기준: 핀 트레이가 채워지고 클릭이 전달될 것. 자동 숨김이나 화면 밖 이동은 UIA 트레이 요소를 없애므로(측정: 숨김 중 버튼 0개), Explorer 작업 표시줄은 제자리에 두고 독이 덮거나 DWM cloak/투명으로 처리하며, cloak 상태에서 UIA 트리가 유지되는지 같은 진단 테스트로 확인한다(실기: 제자리 마스크로 버튼·트레이·캡처가 그대로 유지됨 확인). Windows 자동 숨김 사용자의 기본값은 자동 숨김을 그대로 두고(화면 공간 우선, 트레이는 마지막 목록), Rust에서 새로 생긴 설정 키 `DockReplaceLiveTray`(기본 false)로 실행 중 자동 숨김을 꺼서 트레이를 실시간으로 볼 수 있다. Phase 6 설정 UI에서 노출한다<br>2. `otb-island`: 단일 G2 모핑(n=2.0↔2.6 점프 제거), `FrameClock` 통합, Idle 스왑체인 축소, 위성·전송 버튼 `Circle` 엄격 보존<br>3. **Phase 1 이관 Win32/창/위젯 호스트 연결**: `OutsideClickManager` `WH_MOUSE_LL` 훅, `TouchInput` `WM_POINTER` 브리지, `TextField` IMM32·클립보드, `GlassMenu` 창 호스트·글리프 렌더링, `Surface::{use_monitor_dpi, resample, set_glass_outline, set_dpi_changed_handler}`<br>4. **Phase 3~4(첫 사용처와 함께 구현)**: GPU Refraction 및 G2 SDF, `FluidLook` 나머지 효과, `PaintCache` 그라디언트 캐시, `GlyphId` 및 나머지 글리프, `IconShape` 픽셀 분석<br>5. **`otb-system::pinned_tray` 수집 백엔드 편입**: UIA 트리 읽기(`automation_id` 포함)를 `TrayMonitor`에 연결해 `PinnedTrayView`가 첫 사용처가 됨, `next_deadline` 정리, 가드의 NotificationCenter 분기를 `automation_id`로 도달 가능하게 함. 트레이 오버플로 패널은 작업 표시줄 마스킹 계층과 함께 이식<br>6. **Phase 2.6 잔여**: `start_key` 훅 연결 + `release_win_vk` 합성 Win UP `SendInput`, `service.rs` `worker_running` 카운터, helper `ConnectNamedPipe` 백오프·유휴 종료 | 4변/Dex 독 + TopBar + Island(Mac/Squircle) 1×/2× DPI 스크린샷 비교, 0 메모리 안전성 경고, **첫 실기 서피스 실행 전** `otb-guard` 실기 검증(`Ctrl+Shift+Tab+1` 종료 → 복구, `restore_window` 스타일·DWM 테두리 원복) |
| **Phase 4**<br>런처·퀵설정·알림·Now Bar | 1. `otb-launcher`: 지연 패널 레지스트리 + **공유 `FluidUnfold` 1개** + 숨김 시 `Surface` 유예 해제<br>2. `NowBar` + `ActivityChips` 공통 엔진 통합, `DetailPanel` 4페이지 분리 + G2 비밀번호 입력창, `QuickPanel`/`Classic`/`Edit` 동심 반경(<=22) & `appsKey` 수정, `StartMenu`/`AppDrawer`/`SearchPanel`(O(N²) 레이아웃 제거, `kClose` 정원화), `CalendarPanel`/`NoticePanel`/`NoticeBanners`/`BudsPopup`(프레임당 `readability` 제거, 로고 LRU), `Overview`/`Switcher`(숨김 시 ~66 MiB 해제)<br>3. 전 패널 원형 요소(UI 8.5 원형 토글, 달력 선택일, DND, 44x44 액션 버튼 등) 100% `Circle` 유지 검증<br>4. **Phase 3~4(첫 사용처와 함께 구현)**: GPU Refraction·G2 SDF, `FluidLook` 나머지 효과, `PaintCache` 그라디언트 캐시, `GlyphId`·나머지 글리프, `IconShape` 픽셀 분석<br>5. `Hud` + `OsdGate`(교체 모드의 자체 볼륨·밝기 바와 Windows OSD 투명화, C++ `main.cpp:1396-1403`): Takeover와 같은 리스 규칙(리스 먼저, 실패하면 바꾸지 않음, 가드 복구), Island 밝기 위임(`ShowBrightness`). Island 단독일 때는 Windows OSD와 함께 뜨는 것이 C++ 동작 | 전 런처 패널 기능·외관·애니메이션·DPI 동등성 + 숨김 후 VRAM/Private WS 반환 확인 |
| **Phase 5**<br>데스크톱 위젯·풀스크린·플라이트 | `otb-desktop`: 블러 백드롭 캐시, `WidgetGallery`/`FullscreenTiles` 누락 G2 클립 추가, `WidgetGallery::Hide()` 전체 해제, `FullscreenTiles` `rotate` 수정 + 선택 윤곽선 개선, `FullscreenMedia` 500ms 풀스크린 리페인트 제거, `MediaFlight` GPU 전환(CPU 44 MB 밉맵 제거), `WidgetEditing` 모달 UAF 제거 | 전체 20종 위젯 + 편집 + 갤러리 + 풀스크린 + 플라이트 프레임 캡처 검증 |
| **Phase 6**<br>설정 창 & IconStudio | `otb-settings`: 강타입 `SectionId`/`Block`, 13개 선언적 페이지 모듈, `FluidSpeedPercent`/`FluidMotionSpeed` → `FluidMotionSpeed` 단일 슬라이더 통합 + 1회 마이그레이션(§5.1-2), 6개 UAF 제거, `r=4` 입력창 → G2 `12` 및 세그먼트 대비/좌측 카드 스트로크/더블패스 수정, `IconStudio` 오프스크린 ICO 내보내기 + 임포트 512px 다운스케일 + 경로 검증 + G2 리스트 클립<br>**`otb-shell::Maintenance` 편입**(첫 사용처: 알림 연결·구버전 제거 설정 행, 그리고 `--link-notifications`/`--install-update`/`--remove-classic` 실행 경로): §6.1 P0 #2(사용자 쓰기 가능 `.ps1` 상승 실행 제거)·#3(핸들 유지 해시 검증 후 실행) 적용, 호출자 0건인 `CanInstallUpdate` 삭제 | 13개 설정 페이지 네비게이션/검색/입력/저장/프리뷰 + `IconStudio` PNG/ICO 내보내기 검증 |
| **Phase 7**<br>전수 QA · 곡률 감사 · 최적화 패스 | 1. `otb-qa` 전용 바이너리로 전 화면 1×/2× DPI 스크린샷 비교<br>2. G2 연속곡률 vs Circle 자동 감사(원형 요소 스쿼클화 0건, 인셋 틈새 0건)<br>3. `Measure-Runtime.ps1`로 Fresh/Used Idle CPU·Private WS·프레임 타임 측정 및 목표치(<65 MiB / <100 MiB) 달성 튜닝 | 모든 KPI 달성, `clippy -D warnings` 통과, 회귀 0건 |
| **Phase 8**<br>배포 전환 & 레거시 퇴역 | 1. `.github/workflows/signed-candidate.yml`·`windows-build.yml` & `native/packaging/Build-Package.ps1`을 Rust 산출물로 완전 전환, 실행 파일 개명 시 `Package.appxmanifest`·`Measure-Runtime.ps1`·적용 스크립트 동시 수정 및 ARM64·x64 두 아키텍처 패키지 분리<br>2. `native/`(C++) 및 레거시 `src/`(C#)·루트 레거시 스크립트 아카이브 태그 생성 후 삭제<br>3. `README.md` / `README-ko.md` / `docs/` / `AGENTS.md` / `native/AGENTS.md` 최신화 | 릴리스 패키지(ARM64/x64) 빌드·설치·복구·업데이트 파이프라인 검증 완료 |

---

### 9.1 C++와 의도적으로 다르게 한 동작

C++를 퇴역시킬 때 동등성 차이로 오인하지 않도록, Rust에서 일부러 바꾼 동작을 여기에 모은다.

| 영역 | C++ | Rust | 이유 |
| --- | --- | --- | --- |
| 세로 독 자동 숨김의 사용 중 판정 | `Dock::InUse`가 가로 식(status 위 −12 ~ +56)을 세로에도 씀 | start부터 status까지의 열 ±12 (`auto_hide::near`) | C++ 식이면 세로 독의 앱 위에 포인터가 있어도 900 ms 뒤 숨음(버그) |
| 세로 독 세로 위치(교체 모드 아님) | 모니터 높이 기준(작업 영역은 x만 보정) | 작업 영역 높이와 위쪽 기준 (`DockSurfaces::boxes`) | 보이는 하단 작업 표시줄이 상태 열을 가리고 클릭을 막음 |
| 세로 독 + 교체 모드 + `DockReplaceLiveTray` | (키 없음, Rust 신규) | 무시하고 Windows 자동 숨김 유지, 트레이는 Reveal | 자동 숨김을 끄면 투명한 하단 작업 표시줄이 창 아래 빈 띠를 예약함 |
| 세로 독 + 교체 모드 + 사용자 자동 숨김 꺼짐 | 측면 띠 예약 | 측면 예약 없음 | 한계: 투명한 하단 작업 표시줄이 아래 띠를 계속 예약함(사용자 설정에서 옴). 세로 교체 모드는 Windows 자동 숨김을 켜고 쓰는 것을 전제로 함 |
| 다크 모드의 독 판 | 앱이 다크면 독도 어두운 유리(30% 어두운 색) | 다크 모드에서도 밝은 반투명 유리가 기본. 어두운 독은 `SeparateDockTheme` + `DockTheme`(2, 또는 0으로 Windows 다크 따름)로만 | 사용자 요청(2026-12-11): 원본 캡처의 밝은 독을 다크 모드에서도 유지 |
| 창 미리보기 썸네일 모서리 | 우물 위에 직각 썸네일 | 썸네일을 우물 안쪽 3 DIP로 들여 사각형이 반경 8 곡선 안에 머묾(DWM 레이어는 클립 불가) | Windows.Graphics.Capture로 둥글게 하면 창마다 캡처 세션·프레임 복사로 VRAM·GPU가 크게 늘어 제외 |
| 더보기 패널 닫기 | 전역 저수준 마우스 훅(`WH_MOUSE_LL`)으로 바깥 클릭 감지 | 키와 패널에서 포인터가 벗어나면 330 ms 뒤 닫기, 포그라운드가 바뀌면 닫기 | 상시 전역 훅 없이 같은 결과(성능, 안정성) |
| 숨긴 패널 해제 | 패널 창과 표면을 계속 보유 | 숨긴 뒤 30초(`RELEASE_AFTER`)에 표면·캐시를 놓고, 바깥 누르기 훅도 쉬다가 30초 뒤 끝냄(패널끼리는 훅 하나를 넘겨 씀). 달력(2×) 측정: 열기 전 35.8/32.1 MiB(Private WS/VRAM) → 닫고 표면 보유 49.8/53.6 → 해제 46.1/49.4 → 패널을 아예 없애도 46.0/49.4. 해제가 패널 몫을 다 돌려주고, 남는 ~10/17 MiB는 처음 그릴 때 생기는 장치·글꼴 공유 상태 | §4.1 숨김 시 유예 해제 |
| 활동 감시 주기 | Clock hive를 항상 2·6초마다 읽음 | 폴더 변경 알림 뒤 2초·6초 두 번만 다시 읽고, 녹화 중일 때만 1초. 섬이 보일 때만 스레드가 있음(12초 측정에서 4회: 첫 읽기와 폴더 알림) | 상시 폴링 제거(§5.3) |
| TopBar 잉크 | 막대 영역 자체를 샘플링(거의 투명한 캡슐 포함) | 막대 바로 아래 2px 띠를 샘플링 | 막대 자신이 섞이지 않음; 캡처 제외 속성(WDA_EXCLUDEFROMCAPTURE)은 사용자 스크린숏·녹화·화면 공유에서도 빠지므로 쓰지 않음 |
| `.exe` 고정 앱 실행 | 작업 폴더 없이 실행 | 프로그램 폴더를 작업 폴더로 지정 (`actions::program_folder`) | 작업 폴더에 의존하는 앱이 탐색기에서 실행한 것과 같게 동작 |
| 고정 트레이 UIA 속성 감시 | 위치·이름 등 속성 변경 이벤트 | 힙 값이 없는 스칼라 속성(IsOffscreen)만 감시 | windows-rs 0.62 `#[implement]` shim의 VARIANT 이중 해제 (§6.2 FFI 규칙) |
| 고정 트레이 스캔 | 보이는 동안 1초 `PrintWindow` 픽셀 폴링 | UIA 구조·속성 이벤트로만 다시 스캔 | 상시 아이들 폴링 제거 (§5.3) |
| 숨긴 패널 해제의 범위 | (해제 없음) | 30초 뒤 그리기 표면에 더해 창의 합성 대상·루트 비주얼까지 놓고(다음 열기에서 다시 만듦), 1초 뒤 `IDXGIDevice3::Trim`과 합성 장치 Trim으로 드라이버 풀을 돌려받음 | 합성 대상이 살아 있으면 창 크기만큼의 합성 자원이 남고, 놓은 표면 메모리는 드라이버가 쥐고 있음. Trim은 작업 집합 트림(금지)이 아니라 D3D가 유휴 시 권하는 호출 |
| 데스크톱 개요(Overview) 크기 | 패널이 아닌 전용 창 | 공통 패널(`covers_monitor`)로 포인터 모니터 전체, 30초 뒤 표면·데스크톱 사진·아이콘 해제, 사진은 GPU에 한 번만 올림(C++는 매 프레임 업로드). 측정(2×, 창 1개, 각 지점 3초 뒤 재확인): 열기 전 35.8/31.9 MiB(Private WS/VRAM) → 열림 41.1/122.6 → 숨김 41.1/122.6 → 해제 36.8/73.6 → 패널 제거 32.7/74.3(해제와 제거의 차이 1 MiB 미만; 기준선과의 ~42 MiB는 제거 뒤에도 남는 장치·합성기 공유 상태). 열린 상태 VRAM은 실행마다 122~281로 흔들림(DWM 썸네일·백드롭). 열린 동안 창의 생김·닫힘은 셸 훅(RegisterShellHookWindow, 열린 동안만 등록)으로 받음(C++는 700ms 확인) | §4.1 숨김 해제, ~66 MiB 항목 |
| OSD·토스트 게이트의 창 이벤트 | 모든 프로세스의 창 생성·표시 WinEvent | 감시할 프로세스(OSD: explorer.exe, 토스트: ShellExperienceHost·ShellHost)마다 훅, TaskbarCreated 때 새 PID로 다시 검 | 다른 앱의 창·툴팁·메뉴가 나타날 때마다 UI 스레드가 깨던 것 제거(§5.3) |
| OSD·토스트 게이트의 기록 | 게이트마다 따로 둔 텍스트 리스 파일(native-osd-lease.txt, native-toast-lease.txt) | 가드의 리스 하나에 종류별 항목(Osd, Toast)으로 기록하고 작업 표시줄 홀드와 함께 씀(각자 자기 종류만 바꾸고 다른 항목은 유지), 원래 모습은 창 속성에도 남김(takeover의 mask) | 가드 하나가 모든 복구를 맡음; 리스 형식 하나 |
| Wi-Fi 재검색 | 스레드가 `WlanScan` 뒤 완료 알림을 최대 4.5초 기다린 뒤 목록을 읽음 | 서비스 작업자가 `WlanScan`만 보내고, 완료·실패 알림(ACM 7/8)이 다시 읽기를 부름. 페이지는 목록이 바뀌거나 4.5초가 지나면 회전을 멈춤 | 기다리는 스레드 없음. 결과는 같음(Windows의 마지막 목록) |
| 소리 출력 전환 | `IPolicyConfig`를 늘 시도 | 처음 읽을 때 한 번 만들어 보고, 안 되면 경고 하나를 남긴 뒤 다른 출력 목록을 숨김(사용 중 출력과 음량만) | 눌러도 아무 일 없는 전환 키를 보이지 않음 |
| 실패한 새 Wi-Fi 프로필 | `ConnectWifi`가 만든 프로필을 실패해도 남김(다음엔 "저장된 네트워크"로 보고 비밀번호를 묻지 않음) | 여기서 처음 만든 프로필로 한 첫 시도가 실패하면(ACM 10의 실패 사유, 11) `WlanDeleteProfile`로 지우고 상태 줄에 "저장하지 않았습니다…". 이전부터 있던 프로필은 지우지 않고, 실패한 네트워크는 다시 누르면 비밀번호 카드(새 비밀번호로 같은 이름의 프로필을 덮어씀) | 틀린 비밀번호를 다시 입력할 길이 없던 문제 |
| 가려진 데스크톱 위젯 | 시스템·네트워크·배터리처럼 기계를 읽는 타일만 가려지면 그리기를 건너뛰고, 타이머는 계속 깨어남(시계는 계속 그림) | 최대화·전체 화면 창이 모니터를 덮으면 그 모니터의 위젯 전부(시계 포함)가 타이머 없이 잠듦. 잠든 동안만 포그라운드·최소화·앞 창의 이동 끝 WinEvent를 걸고, 앞 창을 원래 크기로 되돌린 경우(위치 변경 이벤트뿐)를 위해 잠든 동안만 1분 백스톱. 측정: 가려진 10초 동안 깨어남 0 | §5.3 쉬는 동안 깨어남 0 |
| 위젯 블러 배경 | 다시 그릴 때마다 반해상도 GaussianBlur | 위젯마다 블러 결과를 자기 캔버스 비트맵에 한 번 만들어 두고(배경화면·모니터·위치·크기·블러 값이 바뀔 때만 다시), 다시 그릴 때는 그 비트맵만 깖 | 분 경계마다 위젯 수만큼 블러하던 비용 제거 |
| 듀얼 시계 시간대 | 그릴 때마다 시간대 목록을 훑고 `GetTimeZoneInformationForYear` | id마다 한 번 찾아 두고 `SystemTimeToTzSpecificLocalTimeEx`(동적 규칙), 시간·시간대 변경 때 다시 찾음 | 비용과 일광 절약 경계 |
| 리마인더 완료 | 표시 순서 index로 지움 | 잠금 안에서 그 자리의 글자가 그린 글자와 같을 때만 지움(아니면 다시 읽음) | 그 사이 파일이 바뀌면 다른 항목이 지워지던 경합 |
| 날씨 요청 | WinHTTP 기본 설정, 본문 256 KiB | HTTPS→HTTP 리디렉션 금지(업데이트와 같은 정책), 1 MiB 넘으면 실패, 키·좌표는 로그에 남기지 않음 | 보안 |
| 전체화면 보드 이동 | 두 타일을 맞바꿈(`std::swap`) | 빼서 새 자리에 넣음(사이 타일이 한 칸씩 밀림) | 여러 칸 끌면 순서가 뒤섞이던 버그 |
| 전체화면 보드 편집 | 길게 눌러 편집 띠(크기·이동·제거·+ 선택기) | 타일 오른쪽 클릭 메뉴(크기, 앞으로, 뒤로, 제거, 위젯 추가, 바로가기 추가) | ponytail: 같은 저장 토큰, 편집 띠 UI는 생략 |
| 전체화면 미디어 다시 그리기 | 500 ms 타이머로 화면 전체 | 시계는 분 경계에만, 재생 웨이브는 보일 때만 | §5.3 |
| 미디어 창 플라이트 그림 | 캡처를 CPU에 원본+밉맵 3단(4K 창이면 ~44 MB)으로 두고 창이 돌아올 때까지 보유 | 캡처 픽셀은 첫 프레임에 GPU로 올리고 바로 버림, 심하게 눌린 줄은 D2D 고품질 큐빅 축소, 최소화 동안 반 크기 GPU 사본(원본의 1/4)만 보유. 측정(1772×1186 창): 최소화 동안 VRAM +2.1 MiB(C++는 CPU 10.6 MiB), 왕복 뒤 시작 수준으로 돌아옴 | 계획 ~44 MB 항목 |
| 미디어 창 플라이트의 Windows 애니메이션 끄기 | 창이 앞에 있는 동안 계속 꺼 둠, 자체 리스 파일 | 가드 리스(MediaFlightTarget)에 먼저 기록한 뒤 끄고(리스 실패나 설정 실패면 비행 안 함, 원래 꺼진 창은 건드리지 않음), 착지마다 즉시 되돌림. 돌아오는 비행은 다시 기록하고 끔 | 다른 앱 창 상태를 바꾸는 시간을 최소로 |
| 플라이트 뒤 애니메이션 되돌리기의 한계 | 착지·해제 때 항상 켬(원래 값 확인 없음) | 원래 값을 `DwmGetWindowAttribute`로 읽어 이미 꺼진 창은 건드리지 않음. 다만 이 속성은 문서상 Set 전용이라 읽기가 실패하면 Windows 기본(켜짐)으로 보고, 앱이 스스로 꺼 둔 창이면 착지 뒤 켜짐 | C++와 같은 한계(동등성 범위) |
| 플라이트 평면 표면 | (C++ 평면 Surface 보유) | 창을 붙잡은 동안 평면 표면을 유지하고 놓을 때 함께 버림 | 비행마다 표면을 다시 만들면 VRAM이 비행마다 ~3.4 MiB 늘었음 |
| 패널 Trim | DXGI Trim | `ID2D1Device::ClearResources`도 함께 | 레이어 중간 텍스처(전체화면 한 장 ~20 MB)가 D2D 캐시에 남던 것. 전체화면 미디어 해제 뒤 VRAM 106.5 → 70.3 MiB |
| Windows 알림 연결(ID 등록) | 사용자 쓰기 가능 폴더의 `Register-Identity.ps1`을 `runas` PowerShell로 실행 | IAppxFactory로 패키지를 만들고 `PackageManager.AddPackageByUriAsync`(AllowUnsigned, 외부 위치)로 프로세스 안에서 등록, 승격 없음. Windows가 관리자를 요구하면 알리기만 함 | §6.1 P0 #2 (C# 방식과 같음) |
| 업데이트 설치 | 해시 확인 뒤 경로로 다시 열어 `CreateProcessW` | 해시를 읽은 핸들을 쥔 채 실행(64 MiB 상한) | §6.1 P0 #3 |
| 아이콘 편집기 내보내기 | 창 위에 그려 읽어 냄 | 픽셀로 크기마다 오프스크린에서 만듦 | 창 상태와 무관, 테스트 가능 |
| 설정 "작업표시줄 자동 숨기기" | 교체 중이 아니면 아무것도 안 함(문구 없음) | 같지만 "Windows 작업표시줄을 대체하는 동안에만 바꿀 수 있습니다"라고 알림 | 누른 결과가 보이도록 |
| 독 시계 초 표시 | 1초마다 상태 조각 전체를 다시 그림 | 시계 글자만 바뀌면 그 띠만 DComp 부분 갱신(`Surface::draw_part`), 날짜·다른 변화는 전체 | Idle CPU 목표 |
| 패널 WM_CLOSE·비활성화 | (C++ 설정 창은 별도 창 클래스) | WM_CLOSE는 숨기기, 비활성화로 닫히는 것은 바깥 누르기로 닫히는 패널만 | 일반 창(설정·아이콘 편집기)이 Alt+F4나 다른 앱 클릭으로 파괴·닫히지 않게 |
| Wi-Fi 비밀번호 | 연결 뒤 `SecureZeroMemory`로 XML만 지움 | 필드는 가림 상태로만 쓰고 복사·잘라내기 없음, 입력 공간을 한 번에 잡아 재할당 없음, 연결 시도 직후와 페이지가 닫힐 때 0으로 지움. 프로필 XML·UTF-16 버퍼도 zeroize, 로그에는 SSID만 | 계획서 G2 비밀번호 입력창 |
| 미디어 창 플라이트의 UI 버전 조건 | `style::Glass95()`일 때만(UI 9.5+) | UI 버전과 무관: Now Bar 캡슐이 보이고 `MediaWindowAnimation`·애니메이션이 켜져 있으면 | 기본값 UI 8.5에서 캡슐은 보이는데 재생 창이 지니로 독에 들어감(실기); AGENTS.md: 기능은 버전과 무관 |
| 지니(창 최소화 → 독 아이콘) | 없음 | 교체 모드, `MinimizeGenie`(기본 켬), UI 버전 무관 | 사용자 요청(§9.8 이후 실기 반영) |

### 9.2 Phase 3 현황 (2026-12-11)

옮긴 것: 독 4변과 Dex, 교체 모드(마스크, 자동 숨김 유지·Reveal, 리스), 독 자동 숨김, 전체 화면 숨김(모니터별), 더보기 패널, 툴팁, 창 미리보기, 다중 모니터(제자리 재배치), 독 판과 테마 추종, 투명 효과 꺼짐에서의 잉크, TopBar(핀 트레이, 위 띠 예약), Dynamic Island(Mac/Squircle, 미디어 카드와 커버, 활동, 알림, 위 띠 예약). 모두 쉬는 동안 프레임 0·폴링 없음(활동 감시는 폴더 알림 뒤 2·6초 재확인, 녹화 중에만 1초, 상시 주기 없음).

완료 기준 대비 남은 것:
- Phase 7 Idle 측정: 개요를 한 번 연 뒤에는 패널을 없애도 기준선보다 VRAM ~42 MiB가 남음(달력은 ~17 MiB). DWM 썸네일 관련 합성기 자원이나 큰 백드롭 캐시로 추정, 원인 확인과 함께 잼.
- 4변/Dex 독 + TopBar + Island(Mac/Squircle) **1×/2× DPI 스크린샷 비교**: 2× 캡처만 있음. 1× 쌍(otb-qa 오프스크린 또는 Surface zoom 0.5)과 C++ 나란히 비교는 Phase 7 감사에서 함께 한다(표면마다 그리기가 살아 있는 창에 묶여 있어 오프스크린 경로를 따로 내야 함).
- 적응 잉크 2단계(투명 효과 켜짐에서 이벤트 샘플링), dock_look(사용자 독 바탕·사진·블러), 독 진행바·`9+` 배지, 미디어 칩(TopBar)과 NowBar, 알림 앱 아이콘, 창 미리보기 FluidArrival, Island 제목 marquee·눌림 표시·ShareX 녹화 폴더·OBS/Snipping Tool 정지.
- Phase 3 #3 나머지 호스트(TouchInput WM_POINTER, TextField IMM32, GlassMenu 창 호스트), #4 FluidLook·GPU Refraction 등은 첫 사용처(Phase 4)와 함께.

실기 확인 목록(사용자 동의 필요, 한 번에 부탁):
- 세로 독(클릭, 드래그, 자동 숨김 슬라이드), 세로 교체 모드, Dex(시작·데스크톱·작업 보기·파인더, 글자 가독성).
- 더보기 패널(220ms 열기, 330ms 닫기, 휠, 클릭), 툴팁 위치, 창 미리보기(클릭 전환, X 닫기), 두 모니터 독과 창 이동.
- 교체 + TopBar 또는 Island: 위 26px 예약, 작업 끝내기·--stop 뒤 해제.
- Island: 실제 음악 재생(커버, 카드 키, 시크), 카드 연 채 다른 앱에서 마우스 끊김 없음, Clock 앱 타이머/스톱워치, Game Bar 녹화(Win+Alt+R; 섬·활동 칩의 중지 키를 누른 뒤 **새 녹화가 시작되지 않음**), 실제 알림 표시와 열기, Squircle 스타일.
- 투명 효과 켜고 독 판·잉크.
- 달력(위 막대 시계, 빠른 설정 시계)과 빠른 설정(독 상태 키): 열기·닫기·Esc·바깥 누르기, 슬라이더 드래그와 휠, 그룹 펼치기. 시스템 상태를 바꾸는 토글은 **켜 보고 원래대로 되돌리기**를 짝으로: 방해 금지, Wi-Fi 무선, 블루투스 무선, 음소거, 화면 유지, 다크 모드(앱 설정), 설정 스위치 하나.
- 소리 페이지(플레이어의 출력 키): 음량 드래그·음소거, **다른 출력으로 바꿨다가 원래 출력으로 되돌리기**(Windows 기본 장치가 바뀜).
- Wi-Fi 페이지(빠른 설정 Wi-Fi 타일의 바로가기): 재검색, 연결된 네트워크 누르면 끊김(**다시 연결로 되돌리기**), 저장된 네트워크 연결, 새 보안 네트워크에 비밀번호 입력·틀린 비밀번호의 Windows 안내 문구(새 프로필이 Windows에 저장됨), Wi-Fi 끄기·켜기.
- 블루투스 페이지(빠른 설정 블루투스 타일의 바로가기): 재검색(등록된 기기·새 기기·LE 기기), 등록된 기기 **연결 끊기 뒤 다시 연결**, 새 기기 페어링(Windows 코드 창; 원치 않으면 취소), 등록된 기기 오른쪽 클릭 → Windows 블루투스 설정, 블루투스 끄기·켜기. 등록 해제 메뉴(질문 포함)는 패널 메뉴 호스트와 함께 남음.
- 전원 페이지(빠른 설정 배터리 키): 배터리 카드·충전 상태, **Windows 성능 모드를 바꿨다가 원래 모드로 되돌리기**, 전원 관리 옵션이 여럿이면 **바꿨다가 되돌리기**. 삼성 성능 모드·충전 W·데스크톱 소비전력 추정은 삼성 키와 함께 남음.
- 데스크톱 개요(교체 모드의 독 데스크톱 키, Win+Tab; NativeTaskView면 Windows 작업 보기): 데스크톱 줄·창 카드 썸네일, **새 데스크톱 만들기 뒤 닫기**, 다른 데스크톱으로 전환, 카드 눌러 창 앞으로, 카드 X로 창 닫기(닫아도 되는 창으로).
- Alt+Tab 창 전환(교체 모드, NativeAltTab 꺼짐): Alt+Tab·Shift+Tab 돌기, 화살표·Home·End, Alt 떼면 전환, 카드 클릭, Esc·바깥 누르기로 취소, 관리자 권한 창이 앞에 있을 때 Alt 떼기(120ms 확인으로 잡힘), 보이는 동안 창 닫기. 전환 뒤 **다른 앱의 창에 포커스가 실제로 옮겨 가는지**(작업 표시줄에서 깜빡이기만 하지 않는지; 우리 프로세스가 포그라운드가 아니어서 AttachThreadInput 폴백을 타는 경우).
- 알림 배너(Windows 알림 배너가 켜진 PC에서): 새 알림이 오른쪽 아래 카드로 7초, 같은 앱은 "알림 N개"로 합침, 셋까지 위로 쌓임, 마우스를 올리면 유지, X는 숨기기만(Windows 알림은 남음), 카드를 누르면 앱 열기, Galaxy Connect 알림은 아래 가운데 작은 카드, 섬이 있으면 섬이 먼저 받음, 알림 소리(wav) 설정. 이 PC는 ToastEnabled=0이라 C++처럼 배너가 뜨지 않음.
- Galaxy Buds 팝업(교체 모드, Buds가 있을 때): 버즈를 켜서 연결하면 아래 가운데 카드(모델 그림은 삼성 설정 앱이 있을 때)·배터리, 삼성 설정의 연결 알림이 같은 카드로 대신 뜨는지, 카드 누르면 블루투스 페이지, 방해 금지 중에는 뜨지 않음, 섬이 있으면 섬이 받음.
- 교체 모드의 볼륨·밝기 막대: 볼륨 키(끝에 닿았을 때 포함)·밝기 키를 누르면 Windows 막대 대신 아래 가운데 막대, 빠른 설정이 열려 있거나 섬이 있으면 그쪽이 보여 줌, 출력 장치 전환 직후에는 안 뜸, 전체 화면 게임 위에서는 Windows 막대로 돌아감, 종료·--restore·강제 종료(가드) 뒤 Windows 막대가 다시 보임.
- 교체 모드의 Windows 알림 팝업 숨김: 우리 배너가 뜰 때 Windows "새 알림" 팝업이 보이지 않음(알림 기록·알림 센터는 그대로), 알림 읽기 권한이 없거나 배너를 끄면 Windows 팝업이 돌아옴, 종료·강제 종료 뒤 복구.
- 빠른 설정 전원 키 메뉴: 메뉴가 뜨는지, 바깥 누르기·Esc로 닫힘, "배터리 및 전원"이 전원 페이지를 엶. 전원 끄기·다시 시작·절전·잠금은 실제로 PC를 끄거나 잠그므로 사용자가 원할 때만.
- 블루투스 기기 오른쪽 클릭 메뉴: "Windows에서 연결 관리", "등록된 기기 제거…"(질문 뒤 실제 등록 해제 — 다시 페어링해야 하므로 사용자가 원할 때만).
- 시작 메뉴·모든 앱 타일 오른쪽 클릭 메뉴: 새로 열기, 관리자 권한으로 실행(UAC), 시작/독 고정 전환, 작업 관리자, 창 닫기, 폴더 이름 변경(폴더가 열림; 이름 입력은 아직), 폴더 풀기, 숨기기/다시 표시, 새 폴더, 폴더로 묶기, 폴더 밖으로 꺼내기 — 시작 화면·앱 화면 파일이 바뀌므로 격리 데이터(.qa-data)에서 먼저. 시작 메뉴 전원 메뉴(잠금·절전·끄기·다시 시작은 사용자가 원할 때만).
- 바탕화면 위젯(설정 DesktopWidgets 켜기; 데스크톱에 창이 생김): 첫 실행 기본 배치, 위젯 끌기·스냅·겹쳐 놓기, 오른쪽 클릭 메뉴(크기·색·열기·배경·정리·제거), 갤러리에서 추가, 클릭하면 앱 열기, 플레이어 키, 최대화 창으로 덮은 동안 깨어남 0(작업 관리자 CPU), **위젯 표시 → 강제 종료 → 데스크톱에 흔적 없음**, 배경화면을 바꾸면 다시 배치. 날씨는 위치를 설정했을 때만 요청.
- 전체화면 미디어(설정 창이 생기면 그 버튼, Phase 6): 실제 재생 곡의 큰 커버·키·시크, 커버 눌러 접기, 보드 타일·동작, 코너 앱, 잠금(사용자가 원할 때만), Esc.
- 미디어 창 플라이트(교체 모드·가드 실행 중, MediaWindowAnimation 켜짐): 재생 중인 앱 창 최소화 → 캡슐로 접힘, Win+M·Win+D, 다른 앱 창에서는 Windows 기본 애니메이션 그대로, **강제 종료 뒤 그 앱 창의 최소화 애니메이션이 돌아옴(가드)**. 다른 앱 창 상태를 바꾸므로 사용자가 원할 때만.
- 설정 창(빠른 설정의 설정 키, `--settings`): 13페이지 이동·검색·토글·슬라이더·콤보·텍스트 입력 저장(격리 데이터에서 먼저), 언어 바꾸기, 충전 효과 미리 보기. 시스템을 바꾸는 행은 사용자가 원할 때만, **바꿨다가 되돌리기**를 짝으로: Windows 작업표시줄 대체(앱이 다시 시작됨), 자동 숨기기(교체 중), 로그인 시 자동 시작(작업 스케줄러 "OneTaskBar.Native" 등록·삭제), 바탕화면 우클릭 메뉴(HKCU 셸 동사, 바깥 복사본이 씀; Windows 11은 "더 많은 옵션 표시" 안), 배경 프리셋 적용(바탕화면·잠금 화면이 바뀜).
- 설치본에서만(설치 교체는 최종 목록): "Windows 알림 연결"(알림 ID 패키지 등록; 승격 없음, 관리자 요구 시 문구), "이전 C# 버전 삭제"(질문 뒤 Remove-Classic.ps1), 업데이트 설치(`--install-update <sha256>`, 받은 설치 파일을 해시 확인 핸들로 실행).
- 아이콘 편집기(설정 → 화면 → 아이콘 편집기): 앱 고르기·검색, 다섯 방식, 이미지 고르기(16 MB·8192px 넘는 파일 거절), 바탕색, 크기, "이 앱에 적용" 뒤 독·시작·위젯 아이콘이 바뀌는지, PNG·ICO 내보내기 파일을 Windows에서 열어 보기, 스퀘어클 스위치.
- 알림 센터(독 시계, 빠른 설정의 "알림 ›"): 그룹 펼치기/접기, 긴 알림 펼치기, 알림 눌러 앱 열기, **알림 하나만 옆으로 밀어 닫기**. "모두 지우기"는 실제 Windows 알림을 되돌릴 수 없이 지우므로 사용자가 원할 때만. 권한이 없을 때 "Windows 알림 연결" 버튼(누를 때만 요청).

### 9.3 Phase 4 현황 (2026-12-11)

옮긴 것: 공통 패널(Launcher/Appear/Rise 모션, 바깥 누르기 공용 훅, 30초 뒤 표면·합성 대상 해제와 드라이버 Trim, 텍스트 필드·IME, 메뉴 호스트, 모니터 덮기·비활성·바깥에서 안 닫힘 훅), 달력, 빠른 설정(타일·슬라이더·편집 모드·미디어 카드·전원 메뉴), 상세 페이지 4개(소리·Wi-Fi·블루투스·전원; G2 비밀번호 입력창), 알림 센터, Now Bar·활동 칩 공통 엔진, 시작 메뉴(고정·폴더·타일 메뉴·전원 메뉴), 검색, 모든 앱(타일 메뉴·숨기기·설치된 앱 갱신과 app screen reconcile), 데스크톱 개요(Overview), Alt+Tab 창 전환(Switcher), 알림 배너, Galaxy Buds 팝업, 볼륨·밝기 막대(HUD)와 OsdGate·ToastGate(가드 리스, 프로세스별 훅).

숨김 뒤 반환(2×, 격리 데이터, `dock-preview --release-table`; 각 지점 3초 뒤; Private WS / VRAM MiB; 패널을 차례로 열어 기준선이 누적됨):

| 패널 | 열기 전 | 열림 | 30초 뒤 해제 | 패널 제거 | 해제−제거 |
| --- | --- | --- | --- | --- | --- |
| 달력 | 35.7 / 32.0 | 64.3 / 80.0 | 54.0 / 37.4 | 54.0 / 37.4 | 0 / 0 |
| 빠른 설정 | 54.0 / 37.4 | 77.5 / 186.3 | 71.4 / 73.7 | 71.4 / 73.7 | 0 / 0 |
| 알림 센터 | 71.4 / 73.7 | 88.4 / 129.5 | 71.0 / 74.2 | 69.0 / 74.2 | 2.0 / 0 |
| 시작 메뉴 | 69.0 / 74.2 | 73.0 / 94.9 | 67.6 / 74.7 | 68.0 / 75.4 | −0.4 / −0.7 |
| 모든 앱 | 68.0 / 75.4 | 70.0 / 86.7 | 66.8 / 75.8 | 66.8 / 75.8 | 0 / 0 |
| 검색 | 66.8 / 75.8 | 85.3 / 103.5 | 83.2 / 92.0 | 83.0 / 92.0 | 0.2 / 0 |
| 개요 | 83.0 / 92.0 | 94.3 / 259.4 | 88.0 / 116.7 | 87.8 / 116.7 | 0.2 / 0 |
| 창 전환 | 87.8 / 116.7 | 86.3 / 129.8 | 84.6 / 80.0 | 81.4 / 80.0 | 3.2 / 0 |

모든 패널이 해제와 제거의 차이 5 MiB 안(기준 충족). 기준선이 쌓이는 몫(처음 그릴 때 생기는 장치·글꼴·합성기 공유 상태, 검색의 카탈로그·기록, 개요 뒤 ~42 MiB)은 패널을 없애도 남는 것으로 Phase 7 Idle 측정에서 다룸.

완료 기준 대비 남은 것:
- 1×/2× DPI 스크린샷 비교와 원형 요소 감사는 Phase 7 감사에서 전 화면과 함께(지금은 2× 캡처만).
- 기능 차이(모듈 주석의 ponytail): 알림 센터의 보낸 쪽 로고·그림, 위쪽 미디어 카드, 오른쪽 클릭 "삭제", 카드 펼침 모션, 독 시계 배지(안 본 알림 수); 시작 메뉴의 최근 항목·휴대폰과 연결 칸, 타일 끌기, 폴더 이름 직접 입력(모든 앱도); 빠른 설정의 그룹 펼침 모션, 두 줄 미디어 카드, 삼성 설정 키·전력 모드 키·절전·자동 시작; 전원 페이지의 삼성 성능 모드·충전 W·데스크톱 소비전력 추정; 앱별 음량 목록; Wi-Fi 인스턴트 핫스팟 행; 공용 FluidUnfold·LaunchBloom과 Fluid 룩 전반(알약 배너, 굴절 스틸, 아이콘 색 번짐); 외부 모니터 밝기(보고값 없을 때 Windows 막대 유지).
- 실기 확인은 §9.2 목록(Phase 4 항목 포함).

### 9.4 Phase 5 현황 (2026-12-11)

옮긴 것(`otb-desktop`): 위젯 카탈로그 20종과 타일 그리기 전부(시계 4종·날짜·진행률·달력(한국 공휴일)·달·강수·날씨(날씨 서비스: 설정 장소 또는 Windows 위치, Weather Channel 키 우선·Open-Meteo, 30분 간격)·시스템·네트워크·저장공간·배터리 2종·케어·플레이어·검색·리마인더·앱·사진), 카드(블러 배경 캐시·색·네이비·틴트·글래스 광학·G2 클립), 데스크톱 호스트(DefView 아래 layered 자식 창, WorkerW·0x052C 없음; 가려지면 타이머 없이 잠듦; 이벤트 큐·pump), 편집(끌기·스냅·빈 곳 찾기·크기·추가·제거·정리·기본 배치·오른쪽 클릭 메뉴), 갤러리(공통 패널, 해제), 전체화면 미디어와 보드·코너, 미디어 창 플라이트(GPU 그림, 가드 리스). otb-app: 위젯 시작·재배치(모니터·배경화면 서명)·피드·동작, 갤러리, 전체화면 intent, 플라이트.

측정(2×, 격리 데이터):
- 위젯 호스트(`otb-qa widget-host`, 숨긴 자체 부모 창): 기본 배치 7개, 편집 검사 1111111, 시작·해제 사이클 Private WS 33.1 / 33.4 / 32.7 MiB(일정), 가려진 10초 동안 깨어남 0.
- 해제 표(`dock-preview --release-table`): 갤러리 해제 33.9/42.0 = 제거 33.9/42.0; 전체화면 미디어 해제 45.0/70.3 ≈ 제거 44.8/70.3, 2회차 43.5/70.3(누적 없음).
- 플라이트(`otb-qa flight-check`, 자체 창): 리스 항목 [1,1,1] → 0, 착지·복원·동시 최소화 뒤 0; 1772×1186 창 최소화 동안 VRAM +2.1 MiB(C++ CPU 10.6 MiB), 2·8라운드 모두 시작 수준으로 돌아옴.

완료 기준 대비 남은 것:
- AppPicker(위젯 "다른 앱 고르기", 전체화면 빈 코너 고르기), 위젯 그룹 선택·마키 드래그, 위젯 도착·눌림 모션(Fluid), 플레이어 위젯 커버 팔레트(평균색으로 대체), 네트워크 아이콘 신호 막대, 충전 링 그라디언트, 캡슐이 받는 순간의 범프(`receive`), 플라이트 돌아오는 길 연결(`prepare_restore`를 독·Now Bar의 앱 열기에서 호출).
- 위젯·전체화면·플라이트의 실기 확인은 §9.2 목록. 1×/2× 캡처 비교와 원형 감사는 Phase 7.

### 9.5 Phase 6 현황 (2026-12-12)

옮긴 것:
- `otb-settings`: 모델(블록·섹션, settings.json 한 번 읽고 저장소의 잠금 편집으로만 씀 — 모르는 키·C++/C# 키 보존, C# 실행 중에는 쓰지 않음), 13페이지(C# 창의 문구·순서·검색어, 페이지 요약), 설정 창(일반 창, 왼쪽 목록·검색, 카드, 드롭다운, 텍스트 필드 하나 공유, 슬라이더는 놓을 때 한 번 씀), FluidSpeedPercent → FluidMotionSpeed 1회 이전(원래 키 보존, C# 실행 중 거절), 충전 효과 미리 보기(BatteryPill 애니메이션).
- 아이콘: `otb-shell::icon_theme`(IconShape — 64px 분석, 이미 스퀘어클 유지, 꽉 찬 사각형 타일, 가장자리색/흰/검 바탕, n=2.8 외곽선과 bevel, 편집기 규칙; 아이콘 워커의 CPU 픽셀에서 WIC 렌더 타깃으로) — 이제 SquircleIcons가 독·런처 패널·위젯에 실제로 적용됨. `otb-settings::icon_studio`(아이콘 편집기; 오프스크린 PNG/ICO 내보내기, 이미지 16 MB·8192px 헤더 검사 뒤 512px 축소, 저장 파일명은 identity SHA-256, 규칙은 64자리 소문자 hex+.png만 읽음, 목록 G2 클립 `Painter::clipped_g2`).
- `otb-shell`: maintenance(P0 #2·#3, `--link-notifications`/`--install-update`/`--remove-classic`), logon(작업 스케줄러 로그인 작업), outside(바깥 복사본 실행·이벤트 응답), menu_entry(바탕화면 우클릭 동사).
- otb-app: 설정 창·아이콘 편집기 패널, 페이지 쓰기/동작 큐(언어 다시 읽기, 위젯 재구성, 아이콘 테마 세대, 독 다시 그리기), 교체 전환 재시작(`--after`), 자동 숨기기(Takeover::set_user_auto_hide, 리스 먼저), `--settings`·`--open-panel widgets` 제어 메시지, 날씨 위치·업데이트 확인 워커, 소리 미리 듣기, 배경 프리셋 적용.

측정·검사(격리 데이터, 2×):
- 설정 창 해제 표 4회: 해제 뒤 VRAM 82.6 / 98.8 / 98.6 / 95.0 MiB, commit 102~104 MiB — 회차별 증가 없음.
- 패널 재생성 반복: 달력 8회 VRAM 30.9 → 26.0 뒤 평탄, 빠른 설정·개요 5회 평탄 — 패널 경로에 회차별 누수 없음(플라이트에서 본 재생성 누수는 패널에는 없음).
- 테스트: 작업 스케줄러 정의 검사(TASK_VALIDATE_ONLY, 등록 없음), 알림 ID 패키지 pack(등록 없음), 해시 핸들 실행, 아이콘 테마 판정·규칙 검증·타일, PNG/ICO 내보내기(9개 크기 각각 그 크기의 PNG), 규칙 행 교체(다른 행 보존), 설정 이전.
- 이 PC에서 실제 등록·설치·삭제·재시작·배경 변경은 하지 않음(§9.2 목록, 최종 보고).

완료 기준 대비 남은 것:
- 관리자 권한 창 지원 행(`admin`) — §9.8에서 사용처·등록을 함께 이식함. 당시 메모: otb-helper의 파이프 서버는 있지만 앱 쪽 사용처(관리자 권한 창 활성화·최소화를 helper로 보내기)가 아직 없어, 등록만 이식하면 켜도 바뀌는 것이 없음. 사용처와 등록(Program Files 복사 + HighestAvailable 작업, 승격된 자기 실행)을 함께 이식. 승격 실행 대상이 사용자 쓰기 가능 exe라는 점은 그때 §6.1 기준으로 다시 판단.
- 업데이트 "설치" 버튼(다운로드 → 해시 확인 → `--install-update`) — §9.8에서 받기·진행 표시·설치 누름까지.
- 설정 창 페이지 이동·카드 도착 모션, UI 버전 미리보기 그림, 아이콘 편집기 `--icon-editor` 인자 — §9.8.
- Phase 7 측정 항목: 설정 창을 한 번 연 뒤 제거해도 VRAM이 ~50 MiB 남음(시작 메뉴 7 MiB, 일반 창 스타일과 무관). Trim의 `ClearResources` 뒤에도 남는지, DirectWrite 쪽(IDWriteFactory 글꼴 컬렉션·글리프 캐시)인지 확인. Idle 목표(< 65 MiB)에 비해 큰 몫이지만 설정 창은 자주 열지 않으므로 Phase 7에서.
- 실기 확인은 §9.2 목록(설정 창·설치본 전용 동작·아이콘 편집기 추가).

### 9.6 Phase 7 현황 (2026-12-12)

측정(`tools/Measure-Runtime.ps1 -Rust -IsolatedFixture`, release 빌드, 빈 격리 데이터 `.qa-data\runtime`, 교체 모드 아님, main + 가드 합산, 2× 모니터, iGPU라 GPU는 dedicated + shared):

| 상태 | Idle CPU(기기 전체) | 한 코어 기준 | Private WS | Private bytes | GPU |
| --- | --- | --- | --- | --- | --- |
| Fresh(패널을 연 적 없음) 수정 전 | 0.0517 % | 0.62 % | 20.8 MiB | 40.7 MiB | — |
| Fresh 수정 뒤(시계 띠 부분 갱신) | **0.0388 %** | 0.47 % | **19.5 MiB** | 39.9 MiB | 12.3 MiB |
| Used(모든 패널을 `--open-panel`로 한 번씩 열고 닫은 뒤 40초) | **0.0368 %** | 0.44 % | **84.8 MiB** | 103.3 MiB | 75.2 MiB |

목표 Fresh < 65 MiB, Used < 100 MiB, Idle CPU < 0.05 % 모두 충족. GC·working set trim 없음(IDXGIDevice3::Trim과 D2D ClearResources만, §9.1).

원인 확인:
- Idle CPU: 시계 초 표시(기본 켜짐, C++와 같음)로 1초마다 깨어나 상태 조각 전체(판·트레이·알약)를 2~3 ms 그렸음 → 시계 띠만 부분 갱신, 독 프레임 ~1 ms. 두 번째 깨어남(보낸 메시지, 짧음)은 그대로.
- 패널별(새 앱마다 한 패널만 열고 닫은 뒤, Private WS / GPU MiB, 기준 18.5 / 11.4): 알림 센터·시작·모든 앱·달력·아이콘 편집기 기준선으로 돌아옴; 개요 22.6 / 26.9(Phase 3의 ~42 MiB는 지금 ~15 MiB); 전체화면 33.4 / 58.0; 설정 50.7 / 43.0; 빠른 설정 83.5 / 75.1; 검색 82.8 / 74.9.
- 빠른 설정·검색·설정의 몫은 패널마다 쌓이지 않음: 모든 패널을 연 Used(84.8)가 빠른 설정 하나(83.5)와 같음 → 처음 그 그리기를 한 패널이 내는 공유 1회 비용. 빠른 설정을 나눠 보니(내용 없이 판만: 기준선으로 돌아옴) 슬라이더 ~16 MiB, 미디어 줄 ~16 MiB 등 그리기 종류에 따라 생기고, 패널의 geometry·paint·glyph·text format 캐시를 모두 버리고 ClearResources·Trim을 해도 남으며, 반복해 열어도 늘지 않음(Phase 6 반복 측정). D2D/DirectWrite 장치 수준 캐시(DComp 장치 공유)로 판단. 장치를 다시 만드는 해제는 비용 대비 이득이 작아(Used 목표 안) 하지 않음.
- 쉬는 동안 깨어남: 기본 설정(섬·TopBar 꺼짐)에서는 독 시계 1 Hz뿐(측정 trace로 확인, 다른 next_wake 없음). 게이트(OSD·토스트)는 교체 모드에서만 서므로 이 측정 범위 밖 — 실기 목록.

곡률 감사:

| 요소 | 기대 | 코드 | 캡처 |
| --- | --- | --- | --- |
| 패널 판(달력·빠른 설정·알림·시작·모든 앱·검색·갤러리·설정·아이콘 편집기) | G2 | `draw_glass_plate(CornerShape::g2)`, `Panel::glass` 외곽선 | `otb-qa captures` 1×/2× 라이트·다크 36장, 2× 모서리 400% 확대에 이음새 없음 |
| 카드·타일·버튼·입력창·목록 | G2 | `Painter::fill/outline` → `CornerShape::g2` 47곳, `clipped_g2`(아이콘 편집기 목록) | 위 캡처 |
| 위젯 카드·테두리·사진 클립 | G2 | **원호 rounded rect였음 → G2로 수정**(card.rs, picture.rs) | widget-pictures(--scale 1/2) |
| 슬라이더 트랙·알약·Dex 알약·섬 트랙 | Pill | `CornerShape::Pill` 36곳 | 빠른 설정 캡처 |
| 빠른 설정 44×44 키·DND·8.5 원형 토글 | Circle | quick.rs:624/665 `p.circle` | 빠른 설정 캡처 |
| 달력 오늘/선택일 | Circle | calendar.rs:175 | 달력 캡처 |
| 섬 위성·원형 버튼 | Circle | island host.rs:714/1007, squircle.rs:120 | (섬 캡처는 남음) |
| 설정 스위치 썸·색 점, 아이콘 편집기 썸·색 원 | Circle | blocks.rs:407/545, icon_studio | 설정·아이콘 편집기 캡처 |
| 독 시작 조각 | Circle | surfaces.rs:196 | dock-preview |
| 앱 아이콘 | IconSquircle(n=2.8) | icon_theme, `CornerShape::IconSquircle` 11곳 | 아이콘 편집기·dock-preview |
| 남은 원호 rounded rect | 그림 안의 아이콘 획(독 그리드 9px·0.5, 시작 글리프 1~3px), Dex 알약(반원 끝 = Pill과 같음) | paint.rs | 예외로 둠 |

완료 기준 대비 남은 것:
- 독 4변·Dex·TopBar·섬의 1×/2× 오프스크린 캡처: 패널·위젯은 오프스크린 경로가 생겼으나 독·섬 그리기는 살아 있는 표면에 묶여 있어 2× dock-preview 캡처만 있음. C++ 나란히 비교는 저장소에 네이티브 빌드·프로브 도구가 없어 최종 목록(네이티브 빌드 뒤 격리 데이터·비교체 모드로).
- 프레임 타임 P99(<4 ms @120Hz) 측정 도구 없음: 패널 모션은 FramePacer, 실측은 실기 목록.
- 위 공유 1회 캐시(~65 MiB)의 정확한 소유자 → §9.8(Direct2D 장치의 일회 배치 버퍼 할당).

### 9.7 Phase 8 현황 (2026-12-12)

한 것:
- exe·가드 리소스(`crates/otb-app/build.rs`): 매니페스트(PerMonitorV2, Windows 10+, common controls 6), 아이콘, 버전 블록(제품 버전 `<Cargo 버전> <빌드 코드>`, `OTB_BUILD_CODE`), Windows SDK rc.exe.
- `Build.ps1`(clippy·테스트 → cargo release → `dist\`), `packaging\`(native\packaging에서 옮김: cargo 빌드, 가드 포함, Register-Identity·IdentityPackage 빠짐, payload flavor `native`; Install.ps1 `-ConnectNotifications`는 앱의 `--link-notifications`로(승격 없음), Uninstall.ps1은 이 사본을 가리키는 바탕화면 메뉴 키를 직접 지움), `tools\Test-UI.ps1`(otb-qa 격리 fixture 4종, summary.json), `.github/workflows/windows-build.yml`(clippy·test·서명 안 된 후보; Cargo 버전을 beta로).
- otb-app `--restore`(제거 프로그램이 --stop 뒤 리스에 남은 것을 돌려놓음).
- 레거시 보관 태그: **`archive/legacy-cpp-csharp`** — 태그 객체 `6a91bad00ebebe2f466eabc64a6ec60baae2c310`, 커밋 `45bd18efc311b87a61522106b797fbb26f1279c0`(annotated, 로컬, push 안 함). 그 다음 커밋에서 `native/`, `src/`와 그것들만 쓰던 루트 설치 스크립트·C# 가드·C# 서명 릴리스 체인(signed-candidate 워크플로, BuildInstaller, Publish-Release, Test-Release*, SignPath 설정)을 지움(800파일). 에셋 도구의 `SquircleGeometry.cs`는 tools로 옮겨 컴파일 확인.
- README(영·한)·packaging README·docs/DEBUGGING.md를 크레이트 기준으로 갱신(빌드 명령, 알림 연결에 관리자 권한 없음, 제거 안내). 서명 안 된 빌드·라이선스 안내는 그대로.

검사: 워크스페이스 clippy -D warnings exit 0, 테스트 결과 38개 모두 ok, x86_64-pc-windows-msvc check exit 0, dock-preview self-test PASS, `Build.ps1 -SkipTests` 통과, `Test-UI.ps1 -Area All` 4/4, `packaging\Build-Package.ps1 -Version 10.0.2 -Beta`(15파일, 설치 프로그램 자체 추출 = zip, exe 10.0.2 A1A4). 측정 수치는 §9.6 인용(릴리스 직전에 다시 잼).

남은 것(최종 보고 목록):
- CI 실행 결과(워크플로는 로컬 커밋만), 서명 릴리스 체인을 Rust 산출물로 다시 만들기(SignPath 설정), stable 채널(9.5.x)은 이 소스로 빌드되지 않음(Cargo 버전 10.0.2만).
- AGENTS.md(= CLAUDE.md)의 영역 표·빌드 명령 갱신: 에이전트 지침 파일이라 다른 세션 요청으로는 고치지 않음. 갱신안 — 표: Dock·takeover `otb-dock`, 패널 `otb-launcher`(panel.rs, quick.rs …), 위젯·전체화면·플라이트 `otb-desktop`, 섬 `otb-island`, 설정·아이콘 편집기 `otb-settings`, 색·곡률 `otb-theme`, 표면 `otb-gfx`, 데이터 `otb-storage`, 시스템 `otb-system`/`otb-winrt`, 셸·설치 동작 `otb-shell`, 소유 루프 `otb-app`, 가드 `otb-guard`(-bin), QA `otb-qa`; 명령: `./Build.ps1 -SkipTests`, `./tools/Test-UI.ps1 -Area All`, 언어 "Rust 2024, windows 0.62, Cargo workspace"; "`Build.ps1` compiles every `src/*.cs`" 문장 삭제.
- Install.ps1 실행·설치본 교체, 실제 알림 등록·업데이트 설치·C# 제거, 태그·브랜치 push, PR, 릴리스.

### 9.8 D 항목: 기능상 남은 것 (2026-12-12)

사용자 요청("남은 거 다 해줘")으로 §9.5~9.7에 남긴 기능을 이었다. 커밋마다 바뀐 크레이트 clippy·test, 4~5커밋마다 전체 점검(워크스페이스 clippy 0, 테스트 결과 38개 ok, `Test-UI.ps1 -Area All` 4/4).

한 것:
- **관리자 권한 창 지원**(`otb-shell::admin`, otb-helper): 켜면 Windows 확인 한 번 — 패키지 밖 사본(`--admin-elevate`)이 runas로 자기 자신을 `--admin-register on|off <SID>`로 실행해 `OneTaskBarHelper.exe`를 `Program Files\OneTaskBar Helper`에 복사하고 HighestAvailable 주문형 작업 `OneTaskBar.Native.Admin`(`--client-exe <앱 경로>`)을 등록. 다른 SID·비승격이면 거절(3/2). 상태는 작업 존재로 읽음. 독 클릭·창 전환·개요의 활성화·최소화가 관리자 창이면 파이프로 helper에 요청(서버 이미지 = Program Files 사본 확인, helper는 클라이언트 PID·시작 시각·이미지 확인). helper는 관리자 창이 앞에 있을 때 Alt+Tab을 앱 control 창(`REMOTE_KEY` WM_APP+96, Attach로 알려 준 창만, 그 창의 PID = 검증된 클라이언트)으로 넘기고 앱 창이 20초 없으면 끝남. §6.1 판단: 승격 실행의 원본은 사용자 쓰기 가능 exe지만 그 실행은 매번 UAC 동의를 거치고, 동의 없이 승격되는 것은 관리자만 바꿀 수 있는 Program Files 사본뿐. Build.ps1·패키지에 helper 포함, Uninstall.ps1은 작업이 있으면 먼저 끄라고 멈춤.
- **업데이트 설치**: 확인이 더 새 릴리스의 `OneTaskBar-Setup.exe`(GitHub 다운로드 주소 접두사, 크기 ≤ 64 MiB, GitHub `digest` SHA-256)를 기억. "업데이트 설치" 첫 누름 = 진행률과 함께 받고 크기·해시를 잡은 핸들로 확인해 `Updates\OneTaskBar-Setup.exe`에 둠, 다음 누름에만 조용한 설치 실행(`install_update`). 버전 비교 때문에 9.5.x 업스트림 릴리스는 이 10.0.2 빌드에 제안되지 않음.
- **AppPicker**(`otb-launcher::app_picker`): 위젯 메뉴 "다른 앱 고르기" → 400×560 시트, 고르면 `Open = app:<id>`. 전체화면 빈 코너(또는 코너 오른쪽 클릭)는 시트 위 목록(전체화면이 닫히지 않게 같은 창 안), `FullscreenAppLeft/Right` 저장, "바로가기 비우기".
- **위젯 그룹**(`otb-desktop::selection`): Ctrl+클릭, 빈 바탕화면 드래그 마키(raw input 메시지 전용 창, 버튼이 눌린 동안만 33 ms 타이머, 아이콘·자기 창 제외), 그룹 끌기(잡은 위젯 기준 스냅, 화면 안에 통째로)·놓기(하나씩 빈 곳)·그룹 메뉴(색·선택 해제·N개 제거), 선택 표시(G2 파란 링). 처음 보는 위젯 도착은 layered 창 불투명도 페이드(0.62 s, 0.07 s 간격; Fluid·애니메이션 켜짐·가벼운 효과 꺼짐) — 프레임마다 다시 그리지 않음.
- **플라이트 돌아오는 길**: 이 앱이 연 창(독·창 전환·개요·플레이어 위젯 `OpenApp`)이 플라이트가 접어 둔 창이면 `otb_dock::actions`가 큐에 넣고 소유 루프가 `prepare_restore`(거절 시 보통 활성화). 플레이어 위젯 클릭은 앱을 다시 실행하지 않고 재생 중인 창을 앞으로.
- **설정 창**: 페이지가 뜰 때 제목·카드가 차례로 떠오르며 나타남(0.32 s, 애니메이션 켜짐만), UI 버전 아래 코드로 그린 빠른 설정 미니어처와 설명(C# UIVersionPreview), `--icon-editor`.
- **ponytail 항목**: 외장 모니터 밝기 DDC/CI(`otb-system::ddc`, `MonitorBrightnessMode` 자동/항상/끄기, 응답하는 모니터만), 알림 센터 보낸 앱 로고·오른쪽 클릭 "삭제"/"이 앱의 알림 모두 지우기"(사용자 선택일 때만 실제 제거), 시작 메뉴 최근 문서(`otb-shell::recent`, Recent 폴더 링크, 로컬 문서만, 추적 꺼짐이면 없음, 700 ms 예산, 워커), 시작·모든 앱 폴더 이름 직접 입력, 빠른 설정 삼성 설정 키(앱 아이콘)·그룹 펼침 모션, Fluid 판의 필드(슬레이트 틸·자두·엠버, 빛 웅덩이 3개)와 무지개빛 테두리.

공유 1회 캐시(~65 MiB)의 소유자(`otb-qa cache-probe`, 새 프로세스마다 한 종류 20회 그리고 ClearResources·Trim 뒤):

| 그리기 | commit | GPU |
| --- | --- | --- |
| 단색 채우기·단색 획·텍스트(영/한/혼합)·레이어 마스크·사각형 그라디언트 | ≈ 0 | ≈ 1 |
| 경로 채우기마다 새 그라디언트 브러시(카드 필름, 수정 전) | +62 MiB | +17 MiB |
| 같은 브러시를 다시 겨눔(수정 뒤) | ≈ 0 | ≈ 1 |
| 반투명 단색 채우기 ↔ 그라디언트 획 교대 2·3·5회 / 8·12·40회 | ≈ 0 / +61 MiB | ≈ 1 / +17 MiB |

- 한 프레임에서 경로 위 단색↔그라디언트 전환이 5~8회를 넘으면 장치당 한 번 ~61 MiB commit(~15 MiB WS)·~17 MiB GPU가 잡히고 그 뒤로 늘지 않음. ClearResources·IDXGIDevice3::Trim·`SetMaximumTextureMemory`(1 MiB까지)로 줄지 않음, Flush로도 안 막힘 → Direct2D 장치의 배치(정점·상수) 버퍼 쪽 일회 할당으로 판단(텍스처 캐시 아님). 빠른 설정·검색·설정이 이 문턱을 넘고, 달력·시작·알림은 넘지 않아 기준선으로 돌아오던 것과 맞음. 장치를 다시 만들 때만 풀림 — §9.6 판단대로 하지 않음(Used 목표 안).
- 고친 것: `otb_theme::linear_gradient` — 정지점 묶음마다 캐시한 브러시 하나를 그리기마다 시작·끝점·불투명도만 바꿔 씀(카드 필름·림·독 면·Fluid 필드·테두리·슬라이더 림). 매 그리기 새 브러시로 생기던 경로(위 둘째 줄)는 없어짐. 남은 것(ponytail: 위젯 카드·섬·미디어 카드·Now Bar·배터리·스크롤 그라디언트는 아직 그리기마다 만듦 — 문턱이 같은 장치 할당이라 메모리 차이는 없음).

남은 것:
- Fluid 룩의 나머지: 알약 배너와 펼침(FluidUnfold), LaunchBloom, 굴절 스틸, 아이콘 색 번짐, 테두리의 느린 회전, 패널 Fluid 펼침. 알림 그림·펼친 카드 로고·카드 펼침 모션·독 시계 배지, 시작 메뉴 최근 항목 페이지·썸네일·휴대폰 칸·타일 끌기, 빠른 설정 두 줄 미디어 카드·전력 모드·절전·자동 시작, 위젯 눌림 스프링, Now Bar 커버 누르기로 앱 열기, 밝기 단축키로 외장 모니터 조절.
- 실기 확인(B·C, 사용자와 함께): 관리자 helper 등록·해제(UAC)·관리자 창 활성화·최소화·Alt+Tab, 업데이트 받기·설치, 마키·그룹 이동, 플라이트 돌아오는 길, DDC/CI 모니터, 최근 문서.

## 10. 검증 전략 및 완료 기준 (Verification & Done Criteria)

1. **연속곡률(G2) 및 원형 보존 검증** (`continuous-corner-curvature-plan.md` §6 기준):
   - **시각 줌 검증**: Dock, Island(Mac/Squircle), Start, Quick, Detail, Notice, NowBar, Settings, Widgets, IconStudio, WindowPreview를 1× 및 2× DPI에서 전/후 스크린샷 촬영 후 200~400% 확대해 직선-모서리 접선 이음새(seam) 부재와 동심 반경 일관성 확인.
   - **원형 100% 보존 감사**: 본 문서 §1.3의 모든 `Circle` 태그 요소(Dock Start, 알림 점/배지, Island 위성·전송 버튼, UI 8.5 원형 토글, 달력 오늘/선택일, DND 버튼, 아날로그 시계·게이지 링, 설정 스위치 썸·Glow 점/링·닫기 버튼 등)가 예외 없이 `Ellipse` 프리미티브로 렌더되어 스쿼클화 **0건**임을 검증.
   - **클립/스트로크/리프랙션 감사**: `WindowPreview` DWM 썸네일, `FullscreenTiles`/`WidgetGallery` 타일, `DockOverflow`/`IconStudio` 스크롤 클립, `NoticePanel`/`BudsPopup` 이미지, `Material`/`FluidArrival` 스트로크에서 1px 틈새나 모서리 돌출 **0건** 확인.
2. **메모리·CPU·애니메이션 성능 검증** (`AGENTS.md` 측정 규칙 준수 — 강제 GC/WorkingSet 트림 금지):
   - `tools/Measure-Runtime.ps1 -Native`로 Fresh / Used(전 패널 순회 후) 30초 샘플 측정. 기준선(§0.1)과 같은 조건으로 잰다: Fresh는 미디어 없음, Used는 미디어 재생 중, main+guard 합산. 조건이 다른 샘플끼리는 비교하지 않는다:
     - Fresh Idle Private WS **< 65 MiB** (기존 124~162 MiB 대비)
     - Used Private WS **< 100 MiB** (기존 161~221 MiB 대비)
     - Idle CPU **< 0.05%** (기존 상시 폴링 제거 확인)
   - 패널 숨김 후 유예 시간 경과 시 활성 GPU `Surface`·타이머·`FrameClock` 슬롯이 0으로 반환되는지 자동 어설션(`otb-qa`) 통과.
   - 애니메이션 프레임 타임 P99 < 4 ms @ 120Hz, 60Hz 제한 모드에서도 페이싱 대기 중 Win32 메시지가 밀리지 않음(추가 입력 지연 1ms 미만) 확인.
3. **안전성·보안·호환성 검증**:
   - `cargo test --workspace` + `cargo clippy --all-targets -- -D warnings` 통과, 모든 `unsafe` FFI 블록에 `// SAFETY:` 불변식 문서화.
   - `otb-qa` 데이터 복사본(`ONETASKBAR_DATA_FOLDER`)에서 기존 C++/C# `settings.json`, `pins.json`, `start-pins.json`, `desktop-widgets.json`, `icons.json`, `layout.json` 무손실 라운드트립 확인.
   - 메인 앱 강제 종료 시 `otb-guard-bin`이 태스크바·OSD·토스트·AppBar·브라우저 창 속성·MediaFlight DWM 전환을 **100% 복구**하는지 검증.
   - `otb-helper` 비권한 프로세스 스푸핑/메시지 주입 차단 테스트 통과.
4. **완료 조건 (Done When)**:
   - 프로덕션 바이너리(`OneTaskBar.exe`)에 테스트/프로브 코드 0줄 포함.
   - C++ `native/src/` 367개 파일과 C# `src/` 392개 파일의 기능·데이터·시각 동등성 및 본 계획서 P0/P1 전 항목 해결이 확인되고 Phase 8 정리까지 완료된 시점.
