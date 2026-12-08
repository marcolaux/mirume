// Bilingual English & German catalog for Mirume.

export const COPY = {
  en: {
    meta: {
      title: 'Mirume — RAW & Video Darkroom for macOS',
      description:
        'A fast, non-destructive RAW and video darkroom for Mac. Cull huge libraries, grade with real film stocks, and view LOG video naturally — your source files are never overwritten.',
    },
    nav: {
      skip: 'Skip to content',
      why: 'Why',
      library: 'Library',
      develop: 'Develop',
      film: 'Film',
      workspace: 'Workspace',
      workflow: 'Workflow',
      shortcuts: 'Shortcuts',
      faq: 'FAQ',
    },
    dial: {
      cue: 'Click an icon or drag the dial',
    },
    shot: {
      zoom: 'Inspect full resolution',
    },
    feat: {
      details: 'In detail',
    },
    hero: {
      subtitle: 'Mirume — RAW & Video Darkroom',
      stamp: 'macOS · Free & Open Source',
      title: 'Your frames. Your darkroom.<br /><span class="serif-i">Fast, flexible, non-destructive.</span>',
      lede: 'Open any folder of RAW photos and LOG video, cull without waiting, and grade with real film stocks — right on your Mac, with zero catalog lock-in.',
      ctaGithub: 'View on GitHub',
      ctaBuild: 'Build from source',
      tabs: {
        compare: 'Wipe Compare',
        grid: 'Library Grid',
        color: '3-Way Color',
        looks: 'Film Stocks',
        easy: 'Easy Mode',
      },
      views: {
        compare: {
          title: '01 / Wipe Compare — Kodak Gold 200',
          caption:
            '<strong>Wipe Compare (Y)</strong> — Drag across the frame to compare the original RAW against Kodak Gold 200.',
        },
        grid: {
          title: '02 / Library Grid & Inspector',
          caption:
            '<strong>Instant contact sheet</strong> — Browse 85,000+ photos and videos by date, straight from your drives or NAS.',
        },
        color: {
          title: '03 / 3-Way Color & Black & White',
          caption:
            '<strong>3-Way Color Balance</strong> — Shape shadows, midtones, and highlights with color wheels, selective color, and B&W.',
        },
        looks: {
          title: '04 / 20 Film Stocks & Match a Look',
          caption:
            '<strong>20 film stocks</strong> — Apply classic emulsions, stack custom LUTs, or match the color of any reference photo.',
        },
        easy: {
          title: '05 / Easy Mode',
          caption:
            '<strong>Easy Mode</strong> — Film looks, Auto Light, Color, and Crop in one quiet column when you just want to finish fast.',
        },
      },
    },
    specs: {
      macTitle: 'Built for Mac',
      mac: 'Native macOS app for Apple silicon',
      mediaTitle: 'RAW & LOG Video',
      media: 'Real-time color for stills and video',
      nondestructiveTitle: 'Non-destructive',
      nondestructive: 'Original files never overwritten, no imports',
      immichTitle: 'Immich',
      immich: 'Optional albums & fast previews',
      licenseTitle: 'Free & Open',
      license: 'MIT license, no account, no subscription',
      caption: 'Every screenshot on this page is the real macOS app',
    },
    statement:
      '<b>A darkroom that stays out of your way.</b> No catalog lock-in, no subscriptions, no proxy files. Point Mirume at any folder or NAS, find the keepers, and grade stills and LOG video — every edit stays <span class="serif-i">reversible</span>.',
    why: {
      originals: {
        title: 'Originals are never overwritten',
        body: 'Mirume never modifies, renames, or writes inside your RAWs or videos. Every rating and edit lives separately, with optional .xmp sidecars.',
      },
      log: {
        title: 'LOG video that just looks right',
        body: 'Flat camera footage from Sony, Canon, Nikon, Fujifilm, Panasonic, DJI, and iPhone renders in natural color on screen — no proxies or transcoding.',
      },
      nas: {
        title: 'Smooth with huge libraries',
        body: 'Open a 100,000-photo archive on an external drive or home NAS and scrub across years without lag — cached previews even work offline.',
      },
    },
    library: {
      eyebrow: '01 — Library',
      title: 'Find the keeper without waiting.',
      body: 'Drop in any folder and start culling right away. Photos, RAW+JPEG pairs, and video clips stay organized by date on a timeline that scrubs across years.',
      plateA: 'DATE TIMELINE & FILTERING',
      plateB: 'LOUPE & EXIF INSPECTOR',
      p1: 'Browse local folders, external drives, camera bodies, Smart Albums, or Immich albums in one sidebar.',
      p2: 'Filter by star rating, 7 color labels, media type, tags, or filename (⌘F), with RAW+JPEG pairs neatly stacked.',
      p3: 'Step through full-resolution RAWs with the arrow keys without waiting between frames.',
      p4: 'Read camera settings, lens info, notes, tags, and Immich status in one clean inspector.',
    },
    develop: {
      eyebrow: '02 — Develop',
      title: 'Easy when you’re fast. Deep when it counts.',
      body: 'Switch between a calm Easy mode and a full pro darkroom whenever you like. Every slider responds live — for both RAW stills and video.',
      tabs: {
        color: '3-Way Color',
        exposure: 'Exposure & Layers',
        easy: 'Easy Mode',
        geometry: 'Crop & Keystone',
        detail: 'Detail & Grain',
        portrait: 'Portrait & Heal',
      },
      panels: {
        color: {
          title: 'Precision color grading',
          summary:
            'Shape shadows, midtones, and highlights with 3-way color wheels, 8-band Color Editor, and B&W mixer.',
          pipeline: '3-WAY WHEELS · COLOR EDITOR · B&W',
          chips: 'Shadows / Midtones / Highlights · Skin Tone · Split Tone',
          bullets: [
            '<strong>3-Way Color Balance</strong> — Independent Shadows, Midtones, and Highlights wheels with lightness sliders, plus a Master wheel.',
            '<strong>Color Editor</strong> — Fine-tune 8 color bands, custom color ranges, and natural skin tone uniformity.',
            '<strong>Black & White Mixer</strong> — Shape monochrome contrast with per-color sliders, optical color filters, and Split Toning.',
            '<strong>Live on stills and video</strong> — Smooth real-time grading on both high-resolution RAWs and 4K LOG video.',
          ],
        },
        exposure: {
          title: 'Exposure, tone & local masks',
          summary:
            'Balance tone, HDR highlights, and curves — plus non-destructive brush, gradient, and AI subject masks.',
          pipeline: 'TONE & HDR · LAYERS · SMART MASKS',
          chips: 'White Balance · Curves · Brush & Gradients · AI Masks',
          bullets: [
            '<strong>Tone & HDR</strong> — White Balance, Exposure, Highlight Recovery, Adaptive Tone, Levels, Curves, Clarity, and Dehaze.',
            '<strong>Layers & Smart Masks</strong> — Combine Brush, Linear and Radial Gradients, color Control Points, and on-device masks for Subject, Background, and People.',
            '<strong>Live Mask Overlay (M)</strong> — See softness and opacity right on the image; hold ⌥ to erase cleanly.',
            '<strong>Always non-destructive</strong> — Every layer stays editable and aligned even after you re-crop.',
          ],
        },
        easy: {
          title: 'Easy Mode — speed without compromise',
          summary:
            'One-click Auto Light, film stocks, and essential sliders in one quiet column when you want to finish fast.',
          pipeline: 'ESSENTIALS IN ONE COLUMN · FULL DARKROOM',
          chips: 'Auto Light · Auto WB · 20 Film Stocks · Undo History',
          bullets: [
            '<strong>One-click Auto Light & Auto WB</strong> — Balance exposure, contrast, shadows, highlights, and warmth in a second.',
            '<strong>Live Film Looks & Match a Look</strong> — Preview all 20 film stocks right on your current RAW.',
            '<strong>Same edit underneath</strong> — Switch to Advanced at any moment; nothing is baked in or locked away.',
            '<strong>Tailored to your flow</strong> — Keep the sliders you reach for most; any advanced tweaks stay visible.',
          ],
        },
        geometry: {
          title: 'Crop, optics & straight lines',
          summary:
            'Level horizons in one click, straighten buildings with Keystone Guides, and correct lens distortion.',
          pipeline: 'CROP · KEYSTONE GUIDES · LENS CORRECTION',
          chips: 'Auto Horizon · Keystone Guides · Distortion & Fringing',
          bullets: [
            '<strong>Crop & Auto Straighten</strong> — Classic aspect ratios (1:1, 4:5, 3:2, 16:9, and more), flip, and one-click horizon leveling.',
            '<strong>Keystone Guides</strong> — Place guide lines along building edges to straighten vertical and horizontal perspective.',
            '<strong>Lens Correction</strong> — Camera lens profiles plus manual Distortion, Chromatic Aberration, and Vignette controls.',
            '<strong>Masks follow your crop</strong> — Local adjustments stay locked to your subject whenever you reframe.',
          ],
        },
        detail: {
          title: 'Sharpness, noise & film grain',
          summary:
            'Dial in natural sharpening, clean high-ISO noise reduction, and organic Fine, Silver, or Soft film grain.',
          pipeline: 'SHARPEN · NOISE REDUCTION · FILM GRAIN',
          chips: 'Halo Control · Fine / Silver / Soft Grain · Focus Peaking (P)',
          bullets: [
            '<strong>Natural Sharpening</strong> — Amount, Radius, Threshold, and Halo Suppression that look consistent from fit view to 100%.',
            '<strong>Noise Reduction</strong> — Separate Luminance, Color, and Detail controls for clean high-ISO shots.',
            '<strong>Organic Film Grain</strong> — Fine, Silver, and Soft grain textures with adjustable strength and size.',
            '<strong>Optics cleanup</strong> — Remove moiré and purple fringing, and check critical sharpness with Focus Peaking (P).',
          ],
        },
        portrait: {
          title: 'Portrait retouch & clean heal',
          summary:
            'Detect faces locally on your Mac and clean up dust or blemishes on non-destructive Heal & Clone layers.',
          pipeline: 'FACE DETECTION · HEAL & CLONE · 100% LOCAL',
          chips: 'Find Faces · Heal & Clone · Natural Skin Texture',
          bullets: [
            '<strong>Automatic Face Detection</strong> — Find faces right on your Mac so portrait adjustments stay aligned if you re-crop.',
            '<strong>Heal & Clone Layers</strong> — Clean up sensor dust, distractions, and blemishes on non-destructive layers.',
            '<strong>Keeps real skin texture</strong> — Softens blemishes and uneven tone without plastic smoothing or losing grain.',
            '<strong>Pairs with Skin Tone & B&W</strong> — Combine cleanly with skin tone balance and Soft Portrait monochrome styles.',
          ],
        },
      },
    },
    film: {
      eyebrow: '03 — Film & Monochrome',
      title: 'Analog soul, <span class="serif-i">spectral</span> craft.',
      body: 'Twenty classic film simulations built in, stackable with your own .cube LUTs, reference look matching, and a black-and-white darkroom with Ansel Adams’ Zone System.',
      colorEyebrow: 'Plate 01 — 20 Film Stocks + Match a Look',
      colorTitle: 'Film stocks you recognize. Looks you can stack and export.',
      colorBody:
        'Every built-in film stock runs live on your RAW using analog film models from spektrafilm. Dial in strength, stack custom .cube LUTs, export any look as a .cube file, or drop in a reference photo with Match a Look.',
      monoEyebrow: 'Plate 02 — Fine-Art Monochrome & Zone System',
      monoTitle: 'Twelve darkroom styles. Eleven tonal zones.',
      monoBody:
        'Preview twelve monochrome styles live on your RAW, shape contrast with classic color filters and split toning, and check exposure across Ansel Adams’ eleven tonal zones beneath the histogram.',
      monoStylesLabel: '12 Built-in Darkroom Styles',
      zoneLabel: 'Zone System Step Wedge',
      zones: [
        'Pure Black — zero shadow detail',
        'Near Black — slight tonality, no texture',
        'Deep Shadows — first hint of texture',
        'Dark Shadows — rich dark foliage & texture',
        'Open Shadow — shaded skin & dark stone',
        'Middle Gray (18%) — anchor exposure tone',
        'Light Midtones — sunlit skin & bright foliage',
        'High Values — sunlit stone & pale highlights',
        'Bright Highlights — textured snow & clouds',
        'Near White — glaring light, subtle sheen',
        'Pure White — specular light sources',
      ],
    },
    workspace: {
      eyebrow: '04 — Workspace',
      title: 'Tabs, splits, and windows that <span class="serif-i">move</span> with you.',
      body: 'Never feel locked into one layout. Split panes side by side, keep multiple tabs in any pane, open extra windows across displays, or expand into Focus mode with one key.',
      tabs: {
        splits: 'Split Panes',
        tabs: 'Multi-Tab Splits',
        multi: 'Multi-Window',
        focus: 'Focus Mode',
      },
      panels: {
        splits: {
          title: 'Contact sheet and darkroom side by side',
          summary: 'Keep your contact sheet on the left and a full-height live RAW darkroom on the right.',
          tag: '⌘\\ SPLIT RIGHT · ⇧⌘\\ SPLIT DOWN',
          chips: '⌘\\ Split Right · ⇧⌘\\ Split Down · ⌥⌘ Arrows',
          bullets: [
            '<strong>Split any pane right or down</strong> — Scroll your contact sheet on the left while developing a full-height RAW on the right.',
            '<strong>Full-height viewer panes</strong> — Grid bars disappear automatically above viewer panes so your photo gets every pixel.',
            '<strong>Instant pane focus</strong> — Jump between panes with ⌥⌘←/→/↑/↓; single-key shortcuts always follow your active pane.',
            '<strong>Drag tabs between panes</strong> — Rearrange your layout on the fly without losing your zoom or scroll position.',
          ],
        },
        tabs: {
          title: 'Multi-tab layouts inside any pane',
          summary:
            'Combine multiple tabbed grids and comparison viewers in one window — each with its own zoom and filters.',
          tag: '⌘T NEW TAB · ⌃TAB CYCLE · ⌘1–9 JUMP',
          chips: '3-Pane Layouts · Per-Tab Zoom · Reopen Tab (⇧⌘T)',
          bullets: [
            '<strong>Mix grids and viewers freely</strong> — Keep a primary viewer on the left, a tabbed grid top-right, and a second comparison viewer below.',
            '<strong>Own state per tab</strong> — Each tab remembers its folder, filters, scroll position, zoom, and open develop tools.',
            '<strong>Quiet when you don’t need it</strong> — A single tab hides its tab bar automatically so small sessions stay minimal.',
            '<strong>Undo closed tabs</strong> — Press ⇧⌘T to bring back a closed tab right where you left off.',
          ],
        },
        multi: {
          title: 'Multiple windows & separate projects',
          summary:
            'Spread windows across displays for dual-monitor grading, with live sync of every rating and edit.',
          tag: '⌘N NEW WINDOW · ⇧⌘N NEW PROJECT',
          chips: 'Dual-Display Grading · Separate Windows · Session Restore',
          bullets: [
            '<strong>Put windows across displays</strong> — Keep your library grid open on one screen while grading on your reference monitor.',
            '<strong>Instant sync everywhere</strong> — Star ratings, color labels, and edits update live across every open window.',
            '<strong>Separate .mirume projects</strong> — Keep client shoots or trips in dedicated project files that restore your exact layout.',
            '<strong>Native Mac windows</strong> — Works naturally with Mission Control, Spaces, and Stage Manager.',
          ],
        },
        focus: {
          title: 'Full-window Focus mode with filmstrip',
          summary:
            'Press ⇧F to expand the active photo across the full window with a quiet filmstrip, without losing your layout.',
          tag: '⇧F FOCUS MODE · F FULL SCREEN',
          chips: 'Unobstructed View · Filmstrip · Preserves Your Layout',
          bullets: [
            '<strong>Expand any viewer instantly</strong> — Press ⇧F to give the active photo the whole window with a quiet filmstrip underneath.',
            '<strong>Your splits wait beneath</strong> — Tabs, grids, and scroll positions stay right where you left them.',
            '<strong>One key to return</strong> — Tap ⇧F or Esc to drop straight back into your multi-pane workspace.',
            '<strong>Hide panels on demand</strong> — Toggle the inspector (I) or darkroom tools (E) whenever you want pure image.',
          ],
        },
      },
    },
    workflow: {
      eyebrow: '05 — Workflow',
      title: 'From camera card to timeline.',
      lede: 'Built for photographers and filmmakers who keep their own storage — local drives, a home NAS, or Immich.',
      video: {
        title: 'Stills & LOG video, side by side',
        body: 'Shuttle clips with J/K/L and step single frames with < and >. LOG footage previews in natural Rec.709 automatically — grade video with the same darkroom tools and export HEVC or ProRes 422.',
      },
      immich: {
        title: 'Native Immich support',
        body: 'Connect your self-hosted Immich server to browse albums, load fast previews over slow NAS connections, and automatically stack finished edits alongside your originals in the timeline.',
        meta: 'Immich Albums · Fast remote previews · Auto render & stack',
      },
      ingest: {
        title: 'Read-only cards & zero lock-in',
        body: 'Cull straight off an SD or CFexpress card without importing junk, then copy only your keepers with verification. Cards stay strictly read-only. Optional .xmp sidecars keep edits from other apps intact, and Capture One catalogs import in one step.',
        meta: 'Read-only cards · Verified copy · .xmp sidecars · Capture One import',
      },
    },
    more: {
      eyebrow: 'And',
      title: 'The rest of what Mirume does.',
      panes: {
        title: 'Tabs, splits & multiple windows',
        body: 'Split any pane right or down (⌘\\, ⇧⌘\\), tear tabs into separate windows, expand to Focus mode (⇧F), and save separate project files.',
      },
      match: {
        title: 'Match a Look',
        body: 'Drop or paste any reference photo to create three color takes right inside your recipe — all locally on your Mac.',
      },
      masks: {
        title: 'Layers & smart masks',
        body: 'Combine brush, linear and radial gradients, color control points, and on-device masks for Subject, Background, and People.',
      },
      heal: {
        title: 'Clean heal & clone',
        body: 'Remove sensor dust and distractions on non-destructive Heal and Clone layers without smearing skin texture or grain.',
      },
      grain: {
        title: 'Organic film grain',
        body: 'Fine, Silver, and Soft grain with adjustable strength and size that looks identical from grid to 100% loupe and export.',
      },
      history: {
        title: 'Snapshots & edit history',
        body: "Save named Snapshots to compare looks, step freely through 100 edits, and create unlimited Virtual Copies (⌘') without duplicating files.",
      },
      optics: {
        title: 'Optics & straight lines',
        body: 'Set keystone guides on architecture, auto-level horizons, and clean up lens distortion, color fringing, and moiré.',
      },
      c1: {
        title: 'Capture One import',
        body: 'Bring in existing Capture One catalogs and folder structures to try Mirume on your real archive right away.',
      },
      lang: {
        title: 'English & German',
        body: 'Full English and German interface throughout, using your Mac’s native date and number formatting.',
      },
    },
    shortcuts: {
      eyebrow: '06 — Shortcuts',
      title: 'One hand on the keys.',
      body: 'Familiar single-key shortcuts inspired by Lightroom, Capture One, and video editors. Press ⌘/ or ? inside Mirume at any time.',
      cats: {
        culling: 'Culling',
        editing: 'Editing',
        video: 'Video',
        tabs: 'Tabs & Splits',
        grid: 'Grid',
      },
      items: {
        culling: [
          ['Previous / Next Photo', ['←', '→', 'Space'], '/'],
          ['Previous / Next Day', ['⌥↑', '⌥↓'], '/'],
          ['Rate 1 to 5 Stars', ['1–5']],
          ['Unrate', ['0', 'U'], '/'],
          ['Reject', ['X']],
          ['Raise Rating', ['↑']],
          ['Switch RAW/JPG or LOG/709', ['↓']],
          ['Zoom Fit ↔ 100%', ['Z']],
          ['Create Virtual Copy', ["⌘'"]],
          ['Close Viewer', ['Esc']],
        ],
        editing: [
          ['Before / After Toggle', ['\\']],
          ['Cycle Split / Wipe Compare', ['Y', '⌘Y'], '/'],
          ['Crop on Picture', ['C']],
          ['Exposure Clipping Warning', ['W']],
          ['Focus Peaking Overlay', ['P']],
          ['Show Mask (active layer)', ['M']],
          ['Brush Smaller / Larger', ['[', ']'], '/'],
          ['Fine Slider Adjust / Nudge', ['⌥-drag', '⌥-scroll'], '/'],
          ['Reset Slider', ['Double-click']],
          ['Copy / Paste / Selective Paste', ['⇧⌘C', '⇧⌘V', '⌥⇧⌘V'], '/'],
          ['Toggle Edit Panel', ['E']],
          ['Export Still or Video…', ['⌘E']],
        ],
        video: [
          ['Play / Pause Clip', ['Space']],
          ['Shuttle Reverse / Pause / Forward', ['J', 'K', 'L'], '/'],
          ['Skip Back / Forward', [',', '.', '⌘←', '⌘→'], '/'],
          ['Step 1 Frame Back / Forward', ['<', '>'], '/'],
          ['Mute / Unmute Audio', ['M']],
          ['Switch LOG / Rec.709 View Assist', ['↓']],
        ],
        tabs: [
          ['New Tab', ['⌘T']],
          ['Reopen Closed Tab', ['⇧⌘T']],
          ['Close Tab / Window', ['⌘W', '⇧⌘W'], '/'],
          ['Next / Previous Tab', ['⌃Tab', '⌃⇧Tab'], '/'],
          ['Select Tab 1–9', ['⌘1–9']],
          ['Split Pane Right', ['⌘\\']],
          ['Split Pane Down', ['⇧⌘\\']],
          ['Focus Adjacent Pane', ['⌥⌘←', '⌥⌘→', '⌥⌘↑', '⌥⌘↓'], '/'],
          ['Full-Window Focus Mode', ['⇧F']],
          ['New Window / New Project', ['⌘N', '⇧⌘N'], '/'],
        ],
        grid: [
          ['Open in Full-Screen Viewer', ['Space', 'Return'], '/'],
          ['Toggle Inspector Panel', ['I', '⌘I'], '/'],
          ['Toggle Edit Panel', ['E']],
          ['Full Screen Window', ['F']],
          ['Search by Filename', ['⌘F']],
          ['Write Photo Note', ['T']],
          ['Before / After on Selected Tiles', ['\\']],
          ['Move to Bin', ['⌫']],
          ['Remove from Library', ['⌘⌫']],
          ['Open Keyboard Shortcuts', ['⌘/', '?'], '/'],
        ],
      },
    },
    faq: {
      eyebrow: 'Questions',
      title: 'Before you point it at your archive.',
      q1: 'Does Mirume ever modify my RAW or video files?',
      a1: 'No. Source media is opened read-only — Mirume never embeds metadata, renames files, or writes proxies beside your originals. Automated tests verify that source files remain completely unchanged after every session.',
      q2: 'Where do my ratings and edits live?',
      a2: 'In a local SQLite library database, plus optional Lightroom-compatible .xmp sidecars next to your photos if you turn them on. Existing XMP metadata from other apps is preserved.',
      q3: 'How does LOG video preview work without proxies?',
      a3: 'Mirume detects common camera LOG profiles automatically and applies a real-time GPU Rec.709 transform on screen. Nothing is re-encoded unless you export a graded still or clip to HEVC or ProRes 422.',
      q4: 'Do I need Immich to use Mirume?',
      a4: 'Not at all. Mirume works with plain local folders, external SSDs, camera cards, and mounted NAS shares. Immich is completely optional — handy if you want album browsing, fast previews over slower connections, or automatic stacked uploads.',
      q5: 'Is there an account, telemetry, or a subscription?',
      a5: 'None. Mirume is free, open-source software under the MIT License. Everything — RAW processing, smart masks, face detection, and Match a Look — runs locally on your Mac.',
      q6: 'What Mac do I need, and how is it built?',
      a6: 'An Apple silicon Mac running macOS 27.0 or newer. Mirume is written natively in Swift with AppKit, Metal, and Core Image (16-bit Display P3). To build from source you need Xcode (Swift 6) and XcodeGen.',
    },
    close: {
      eyebrow: 'Open Source · MIT License',
      title: 'Own your <span class="serif-i">darkroom.</span>',
      lede: 'Free, open-source, and built natively for Apple silicon Macs. Clone the repository and build Mirume.app in minutes.',
      ctaGithub: 'Open on GitHub',
      ctaDocs: 'Read README',
      termTitle: 'Terminal — Build Mirume.app',
      copy: 'Copy',
      copied: 'Copied',
    },
    footer: {
      luts: 'Film LUTs by',
    },
  },

  de: {
    meta: {
      title: 'Mirume — RAW- & Video-Dunkelkammer für macOS',
      description:
        'Eine schnelle, nicht-destruktive RAW- und Video-Dunkelkammer für den Mac. Große Archive sichten, mit echten Filmlooks entwickeln und LOG-Video natürlich ansehen — ohne deine Originaldateien zu überschreiben.',
    },
    nav: {
      skip: 'Zum Inhalt springen',
      why: 'Prinzip',
      library: 'Mediathek',
      develop: 'Entwickeln',
      film: 'Film',
      workspace: 'Arbeitsbereich',
      workflow: 'Workflow',
      shortcuts: 'Kurzbefehle',
      faq: 'Fragen',
    },
    dial: {
      cue: 'Icon klicken oder Rad drehen',
    },
    shot: {
      zoom: 'In voller Auflösung ansehen',
    },
    feat: {
      details: 'Im Detail',
    },
    hero: {
      subtitle: 'Mirume — RAW- & Video-Dunkelkammer',
      stamp: 'macOS · Kostenlos & Open Source',
      title: 'Deine Bilder. Deine Dunkelkammer.<br /><span class="serif-i">Schnell, flexibel, nicht-destruktiv.</span>',
      lede: 'Öffne beliebige Ordner mit RAW-Fotos und LOG-Video, sichte ohne Wartezeit und entwickle mit echten Filmlooks — direkt auf dem Mac, ganz ohne Katalog-Zwang.',
      ctaGithub: 'Auf GitHub ansehen',
      ctaBuild: 'Selbst bauen',
      tabs: {
        compare: 'Wischvergleich',
        grid: 'Mediathek',
        color: '3-Wege-Farbe',
        looks: 'Filmlooks',
        easy: 'Einfach-Modus',
      },
      views: {
        compare: {
          title: '01 / Wischvergleich — Kodak Gold 200',
          caption:
            '<strong>Wischvergleich (Y)</strong> — Direkt im Bild das unveränderte RAW mit Kodak Gold 200 vergleichen.',
        },
        grid: {
          title: '02 / Mediathek & Inspektor',
          caption:
            '<strong>Schneller Kontaktbogen</strong> — Über 85.000 Fotos und Videos nach Datum sichten, direkt von Platte oder NAS.',
        },
        color: {
          title: '03 / 3-Wege-Farbe & Schwarzweiß',
          caption:
            '<strong>3-Wege-Farbbalance</strong> — Tiefen, Mitten und Lichter mit Farbrädern, Farbeditor und Schwarzweiß formen.',
        },
        looks: {
          title: '04 / 20 Filmlooks & Look übertragen',
          caption:
            '<strong>20 Filmlooks</strong> — Klassische Filme anwenden, eigene LUTs kombinieren oder Farben eines Referenzbilds übernehmen.',
        },
        easy: {
          title: '05 / Einfach-Modus',
          caption:
            '<strong>Einfach-Modus</strong> — Filmlooks, Auto-Licht, Farbe und Beschnitt in einer ruhigen Spalte für schnelle Ergebnisse.',
        },
      },
    },
    specs: {
      macTitle: 'Für den Mac',
      mac: 'Native macOS-App für Apple Silicon',
      mediaTitle: 'RAW & LOG-Video',
      media: 'Echtzeit-Farbe für Fotos und Video',
      nondestructiveTitle: 'Nicht-destruktiv',
      nondestructive: 'Originaldateien unverändert, kein Import',
      immichTitle: 'Immich',
      immich: 'Optionale Alben & schnelle Vorschauen',
      licenseTitle: 'Frei & Open Source',
      license: 'MIT-Lizenz, kein Konto, kein Abo',
      caption: 'Jeder Screenshot auf dieser Seite zeigt die echte macOS-App',
    },
    statement:
      '<b>Eine Dunkelkammer, die dir nicht im Weg steht.</b> Kein Katalog-Zwang, kein Abo, keine Proxy-Dateien. Zeige Mirume einen Ordner oder ein NAS, finde die besten Bilder und entwickle Fotos wie LOG-Video — jeder Schritt bleibt <span class="serif-i">umkehrbar</span>.',
    why: {
      originals: {
        title: 'Originale werden nie überschrieben',
        body: 'Mirume verändert, benennt oder beschreibt niemals deine RAWs oder Videos. Bewertungen und Bearbeitungen liegen getrennt — auf Wunsch auch als .xmp-Sidecar.',
      },
      log: {
        title: 'LOG-Video, das sofort stimmt',
        body: 'Flaches Material von Sony, Canon, Nikon, Fujifilm, Panasonic, DJI und iPhone erscheint direkt in natürlichen Farben — ganz ohne Proxies oder Umwandeln.',
      },
      nas: {
        title: 'Flüssig bei riesigen Archiven',
        body: 'Öffne 100.000 Fotos von der externen Platte oder dem NAS und blättere verzögerungsfrei durch Jahre — dank lokalem Cache sogar unterwegs.',
      },
    },
    library: {
      eyebrow: '01 — Mediathek',
      title: 'Das richtige Bild ohne Wartezeit.',
      body: 'Ziehe beliebige Ordner hinein und sichte sofort los. Fotos, RAW+JPEG-Paare und Videos bleiben nach Datum geordnet — mit einer Zeitleiste über ganze Jahre.',
      plateA: 'ZEITLEISTE & FILTER',
      plateB: 'LUPE & EXIF-INSPEKTOR',
      p1: 'Durchsuche lokale Ordner, externe Laufwerke, Kameras, intelligente Alben oder Immich-Alben in einer Seitenleiste.',
      p2: 'Filtere nach Sternen, 7 Farbmarkierungen, Medientyp, Tags oder Dateinamen (⌘F) — RAW+JPEG-Paare bleiben sauber gebündelt.',
      p3: 'Blättere mit den Pfeiltasten verzögerungsfrei durch hochauflösende RAW-Bilder.',
      p4: 'Kameraeinstellungen, Objektivdaten, Notizen, Tags und Immich-Status auf einen Blick im Inspektor.',
    },
    develop: {
      eyebrow: '02 — Entwickeln',
      title: 'Schnell im Alltag. Tief, wenn es zählt.',
      body: 'Wechsle jederzeit zwischen einem ruhigen Einfach-Modus und der vollen Profi-Dunkelkammer. Jeder Regler reagiert in Echtzeit — für RAW-Fotos und Video.',
      tabs: {
        color: '3-Wege-Farbe',
        exposure: 'Belichtung & Ebenen',
        easy: 'Einfach-Modus',
        geometry: 'Beschnitt & Perspektive',
        detail: 'Detail & Korn',
        portrait: 'Porträt & Retusche',
      },
      panels: {
        color: {
          title: 'Präzise Farbkorrektur',
          summary:
            'Forme Tiefen, Mitten und Lichter mit 3-Wege-Farbrädern, 8-Band-Farbeditor und Schwarzweiß-Mixer.',
          pipeline: '3-WEGE-RÄDER · FARBEDITOR · S/W',
          chips: 'Tiefen / Mitten / Lichter · Hauttöne · Teiltonung',
          bullets: [
            '<strong>3-Wege-Farbbalance</strong> — Eigene Farbräder für Tiefen, Mitten und Lichter mit Helligkeitsreglern sowie Master-Rad.',
            '<strong>Farbeditor</strong> — 8 Farbbereiche, eigene Farbauswahlen und gleichmäßige, natürliche Hauttöne.',
            '<strong>Schwarzweiß-Mixer</strong> — Kontraste über einzelne Farbkanäle, klassische Farbfilter und Teiltonung formen.',
            '<strong>Live für Fotos und Video</strong> — Flüssiges Grading in Echtzeit für hochauflösende RAWs ebenso wie 4K-LOG-Clips.',
          ],
        },
        exposure: {
          title: 'Belichtung, Tonwert & lokale Masken',
          summary:
            'Steuere Belichtung, HDR-Lichter und Kurven — plus nicht-destruktive Pinsel-, Verlaufs- und KI-Masken.',
          pipeline: 'TONWERT & HDR · EBENEN · KI-MASKEN',
          chips: 'Weißabgleich · Kurven · Pinsel & Verläufe · Motiv-Masken',
          bullets: [
            '<strong>Tonwert & HDR</strong> — Weißabgleich, Belichtung, Lichterrettung, Adaptiver Ton, Tonwertkorrektur, Kurven, Klarheit und Dunst.',
            '<strong>Ebenen & KI-Masken</strong> — Pinsel, lineare & radiale Verläufe, Farb-Kontrollpunkte und lokale Masken für Motiv, Hintergrund und Personen.',
            '<strong>Live-Maskenansicht (M)</strong> — Kanten und Deckkraft direkt im Bild prüfen; mit ⌥ sauber radieren.',
            '<strong>Immer nicht-destruktiv</strong> — Jede Ebene bleibt bearbeitbar und exakt am Motiv, auch nach neuem Beschnitt.',
          ],
        },
        easy: {
          title: 'Einfach-Modus — Tempo ohne Abstriche',
          summary:
            'Auto-Licht per Klick, Filmlooks und die wichtigsten Regler in einer ruhigen Spalte für schnelle Ergebnisse.',
          pipeline: 'WESENTLICHES IN EINER SPALTE · VOLLE DUNKELKAMMER',
          chips: 'Auto-Licht · Auto-WB · 20 Filmlooks · Verlauf',
          bullets: [
            '<strong>Auto-Licht & Auto-Weißabgleich</strong> — Belichtung, Kontrast, Lichter, Tiefen und Wärme mit einem Klick ausbalancieren.',
            '<strong>Live-Filmlooks & Look übertragen</strong> — Alle 20 Filmtypen direkt auf dem aktuellen RAW beurteilen.',
            '<strong>Dasselbe Rezept dahinter</strong> — Jederzeit in den Experten-Modus wechseln; nichts wird eingebrannt oder versteckt.',
            '<strong>Auf dich zugeschnitten</strong> — Behalte deine wichtigsten Regler im Blick; erweiterte Änderungen bleiben sichtbar.',
          ],
        },
        geometry: {
          title: 'Beschnitt, Optik & gerade Linien',
          summary:
            'Horizont mit einem Klick ausrichten, stürzende Linien per Keystone begradigen und Objektive korrigieren.',
          pipeline: 'BESCHNITT · KEYSTONE · OBJEKTIVKORREKTUR',
          chips: 'Auto-Horizont · Hilfslinien · Verzeichnung & Farbsäume',
          bullets: [
            '<strong>Beschnitt & Auto-Begradigen</strong> — Klassische Formate (1:1, 4:5, 3:2, 16:9 u. v. m.), Spiegeln und automatischer Horizont.',
            '<strong>Keystone-Hilfslinien</strong> — Hilfslinien an Gebäudekanten anlegen und stürzende Linien mühelos ausrichten.',
            '<strong>Objektivkorrektur</strong> — Kameraprofile sowie manuelle Korrektur für Verzeichnung, Farbsäume und Vignette.',
            '<strong>Masken folgen dem Beschnitt</strong> — Lokale Anpassungen bleiben auch beim neuen Bildausschnitt fest am Motiv.',
          ],
        },
        detail: {
          title: 'Schärfe, Rauschen & Filmkorn',
          summary:
            'Natürliche Schärfung, saubere High-ISO-Rauschreduzierung und organisches Fein-, Silber- oder Weichkorn.',
          pipeline: 'SCHÄRFEN · RAUSCHREDUZIERUNG · FILMKORN',
          chips: 'Halo-Schutz · Fein / Silber / Weich · Fokus-Peaking (P)',
          bullets: [
            '<strong>Natürliche Schärfung</strong> — Stärke, Radius, Schwellenwert und Halo-Schutz für konsistente Ergebnisse bis 100 %.',
            '<strong>Rauschreduzierung</strong> — Getrennte Regler für Helligkeit, Farbe und Detailerhalt bei hohen ISO-Werten.',
            '<strong>Organisches Filmkorn</strong> — Fein-, Silber- und Weichkorn mit einstellbarer Stärke und Körnigkeit.',
            '<strong>Optische Korrektur</strong> — Moiré und Farbsäume reduzieren und Schärfe per Fokus-Peaking (P) prüfen.',
          ],
        },
        portrait: {
          title: 'Porträt-Retusche & sauberes Heilen',
          summary:
            'Lokale Gesichtserkennung auf dem Mac sowie nicht-destruktive Heil- und Kopierebenen mit echter Hautstruktur.',
          pipeline: 'GESICHTSERKENNUNG · HEILEN & KOPIEREN · 100 % LOKAL',
          chips: 'Gesichter finden · Heil- & Kopierebenen · Natürliche Haut',
          bullets: [
            '<strong>Automatische Gesichtserkennung</strong> — Findet Gesichter lokal auf dem Mac und hält Anpassungen auch nach dem Beschnitt passend.',
            '<strong>Heil- & Kopierebenen</strong> — Sensorflecken, Störungen und Hautunreinheiten nicht-destruktiv entfernen.',
            '<strong>Natürliche Hautstruktur</strong> — Glättet Unregelmäßigkeiten, ohne Poren oder Filmkorn künstlich weichzuzeichnen.',
            '<strong>Stark mit Hautton & S/W</strong> — Lässt sich nahtlos mit Hautton-Angleichung und Soft-Portrait-Stilen kombinieren.',
          ],
        },
      },
    },
    film: {
      eyebrow: '03 — Film & Schwarzweiß',
      title: 'Analoge Seele, <span class="serif-i">spektrale</span> Präzision.',
      body: 'Zwanzig klassische Filmsimulationen eingebaut, kombinierbar mit eigenen .cube-LUTs, Referenz-Look-Abgleich und eine Schwarzweiß-Dunkelkammer mit Ansel Adams’ Zonensystem.',
      colorEyebrow: 'Tafel 01 — 20 Filmlooks + Look übertragen',
      colorTitle: 'Filme, die du kennst. Looks zum Kombinieren und Exportieren.',
      colorBody:
        'Jede eingebaute Simulation läuft live auf deinem RAW mit analogen Filmmodellen von spektrafilm. Dosierbare Stärke, kombinierbar mit eigenen .cube-LUTs, als .cube exportierbar — oder übernimm Farben per „Look übertragen“ aus einem Referenzfoto.',
      monoEyebrow: 'Tafel 02 — Schwarzweiß & Zonensystem',
      monoTitle: 'Zwölf Dunkelkammer-Stile. Elf Tonwertzonen.',
      monoBody:
        'Beurteile zwölf Schwarzweiß-Stile live auf dem RAW, forme Kontraste mit klassischen Farbfiltern und Teiltonung und prüfe die Belichtung über Ansel Adams’ elf Zonen direkt unter dem Histogramm.',
      monoStylesLabel: '12 eingebaute Dunkelkammer-Stile',
      zoneLabel: 'Zonensystem-Graukeil',
      zones: [
        'Reines Schwarz — keine Schattenzeichnung',
        'Fast Schwarz — erste Tonung ohne Textur',
        'Tiefe Schatten — erste angedeutete Textur',
        'Dunkle Schatten — sattes dunkles Laub & Struktur',
        'Offener Schatten — Haut im Schatten & dunkler Stein',
        'Mittelgrau (18 %) — Anker der Belichtung',
        'Helle Mitten — sonnenbeschienene Haut & Laub',
        'Hohe Werte — heller Stein & lichte Flächen',
        'Helle Lichter — strukturierter Schnee & Wolken',
        'Fast Weiß — gleißendes Licht, zarter Glanz',
        'Reines Weiß — Lichtquellen & Spitzlichter',
      ],
    },
    workspace: {
      eyebrow: '04 — Arbeitsbereich',
      title: 'Tabs, Splits und Fenster, die sich dir <span class="serif-i">anpassen</span>.',
      body: 'Kein starres Ein-Fenster-Korsett. Teile Ansichten nebeneinander, halte mehrere Tabs in jedem Bereich, nutze zusätzliche Fenster auf weiteren Monitoren oder blende per Tastendruck in den Fokus-Modus.',
      tabs: {
        splits: 'Geteilte Bereiche',
        tabs: 'Multi-Tab-Splits',
        multi: 'Mehrere Fenster',
        focus: 'Fokus-Modus',
      },
      panels: {
        splits: {
          title: 'Kontaktbogen & Dunkelkammer nebeneinander',
          summary: 'Links durch den Kontaktbogen blättern, rechts direkt im vollen RAW-Viewer entwickeln.',
          tag: '⌘\\ RECHTS TEILEN · ⇧⌘\\ UNTEN TEILEN',
          chips: '⌘\\ Rechts teilen · ⇧⌘\\ Unten teilen · ⌥⌘ Pfeiltasten',
          bullets: [
            '<strong>Jede Ansicht frei teilen</strong> — Links durch den Kontaktbogen blättern, rechts ein RAW in voller Höhe entwickeln.',
            '<strong>Volle Höhe für Viewer-Bereiche</strong> — Grid-Leisten blenden sich über Viewer-Bereichen automatisch aus, damit Bilder maximalen Raum bekommen.',
            '<strong>Direkter Fokuswechsel</strong> — Mit ⌥⌘←/→/↑/↓ zwischen Bereichen springen; Einzeltasten steuern immer den aktiven Bereich.',
            '<strong>Tabs frei verschieben</strong> — Ziehe Tabs zwischen geteilten Bereichen hin und her, ohne Zoom oder Auswahl zu verlieren.',
          ],
        },
        tabs: {
          title: 'Mehrere Tabs in jedem Bereich',
          summary:
            'Kombiniere mehrere Tab-Übersichten und Vergleichs-Viewer in einem Fenster — jeweils mit eigenem Zoom und Filter.',
          tag: '⌘T NEUER TAB · ⌃TAB WECHSELN · ⌘1–9 SPRINGEN',
          chips: '3-Spalten-Layouts · Eigener Zoom · Tab wiederherstellen (⇧⌘T)',
          bullets: [
            '<strong>Übersicht und Viewer frei kombinieren</strong> — Links die große Lupe, rechts oben eine Übersicht mit mehreren Tabs und darunter ein zweiter Vergleichs-Viewer.',
            '<strong>Eigener Zustand pro Tab</strong> — Jeder Tab merkt sich Ordner, Filter, Scrollposition, Zoom und aktive Entwickeln-Werkzeuge.',
            '<strong>Ruhige Oberfläche bei Einzelansicht</strong> — Bei nur einem Tab verschwindet die Tableiste automatisch.',
            '<strong>Versehentlich geschlossen?</strong> — Mit ⇧⌘T kehrt der geschlossene Tab exakt an derselben Stelle zurück.',
          ],
        },
        multi: {
          title: 'Mehrere Fenster & eigene Projekte',
          summary:
            'Verteile Fenster über mehrere Monitore — Bewertungen und Bearbeitungen bleiben überall live synchron.',
          tag: '⌘N NEUES FENSTER · ⇧⌘N NEUES PROJEKT',
          chips: 'Zwei-Monitor-Grading · Eigene Fenster · Sitzung wiederherstellen',
          bullets: [
            '<strong>Fenster über Monitore verteilen</strong> — Die Mediathek auf einem Bildschirm, die Farbkorrektur auf dem kalibrierten Referenzmonitor.',
            '<strong>Sofort überall aktuell</strong> — Bewertungen, Farbmarkierungen und Bearbeitungen aktualisieren sich live in allen Fenstern.',
            '<strong>Eigene .mirume-Projekte</strong> — Trenne Kunden-Shootings oder Reisen in eigene Projektdateien mit voller Layout-Wiederherstellung.',
            '<strong>Native Mac-Fenster</strong> — Funktioniert ganz selbstverständlich mit Mission Control, Spaces und Stage Manager.',
          ],
        },
        focus: {
          title: 'Fokus-Modus im ganzen Fenster mit Filmstreifen',
          summary:
            'Mit ⇧F das aktuelle Bild ruhig über das gesamte Fenster legen — dein geteiltes Layout wartet darunter.',
          tag: '⇧F FOKUS-MODUS · F VOLLBILD',
          chips: 'Ungestörte Ansicht · Filmstreifen · Layout bleibt erhalten',
          bullets: [
            '<strong>Aktiven Viewer sofort maximieren</strong> — ⇧F legt das aktuelle Bild ruhig über das gesamte Fenster, mit einem schlichten Filmstreifen darunter.',
            '<strong>Dein Layout wartet darunter</strong> — Alle geteilten Bereiche, Tabs und Scrollpositionen bleiben exakt erhalten.',
            '<strong>Ein Tastendruck zurück</strong> — Erneutes ⇧F oder Esc bringt deinen geteilten Arbeitsbereich unmittelbar zurück.',
            '<strong>Leisten nach Bedarf ausblenden</strong> — Mit I und E blendest du Inspektor oder Dunkelkammer jederzeit ein und aus.',
          ],
        },
      },
    },
    workflow: {
      eyebrow: '05 — Workflow',
      title: 'Von der Speicherkarte bis zur Timeline.',
      lede: 'Gemacht für Fotografen und Filmemacher mit eigenem Speicher — lokale Laufwerke, ein NAS zu Hause oder Immich.',
      video: {
        title: 'Fotos & LOG-Video nebeneinander',
        body: 'Steuere Clips mit J/K/L und Einzelbildschritten (< und >). LOG-Material erscheint automatisch in natürlichem Rec.709 — entwickle Videos mit denselben Werkzeugen und exportiere als HEVC oder ProRes 422.',
      },
      immich: {
        title: 'Direkte Immich-Integration',
        body: 'Verbinde deinen eigenen Immich-Server für Alben, schnelle Vorschauen über langsame NAS-Verbindungen und automatisches Zurückspielen fertiger Bearbeitungen als Stack — deine Originale bleiben dabei unverändert.',
        meta: 'Immich-Alben · Schnelle Vorschauen · Auto-Render & Stack',
      },
      ingest: {
        title: 'Schreibgeschützte Karten & kein Lock-in',
        body: 'Sichte direkt von SD- oder CFexpress-Karten ohne Ballast und kopiere nur deine Auswahl verifiziert ins Archiv. Karten bleiben strikt schreibgeschützt. Optionale .xmp-Sidecars bewahren Daten anderer Programme, und Capture-One-Kataloge lassen sich direkt importieren.',
        meta: 'Karten schreibgeschützt · Verifizierte Kopie · .xmp-Sidecars · Capture-One-Import',
      },
    },
    more: {
      eyebrow: 'Und außerdem',
      title: 'Was Mirume noch mitbringt.',
      panes: {
        title: 'Tabs, Splits & mehrere Fenster',
        body: 'Teile jede Ansicht nach rechts oder unten (⌘\\, ⇧⌘\\), ziehe Tabs in eigene Fenster, nutze den Fokus-Modus (⇧F) und speichere eigene Projektdateien.',
      },
      match: {
        title: 'Look übertragen',
        body: 'Ziehe ein Referenzfoto hinein oder füge es ein, um direkt drei Farbvarianten in deinem Rezept zu erzeugen — komplett lokal auf deinem Mac.',
      },
      masks: {
        title: 'Ebenen & KI-Masken',
        body: 'Kombiniere Pinsel, Verläufe, Farb-Kontrollpunkte und lokale Masken für Motiv, Hintergrund und Personen.',
      },
      heal: {
        title: 'Sauberes Heilen & Kopieren',
        body: 'Entferne Sensorstaub und Ablenkungen auf nicht-destruktiven Heil- und Kopierebenen, ohne Hautstruktur oder Korn zu verlieren.',
      },
      grain: {
        title: 'Organisches Filmkorn',
        body: 'Fein-, Silber- und Weichkorn mit einstellbarer Stärke und Größe — konsistent zwischen Übersicht, 100-%-Lupe und Export.',
      },
      history: {
        title: 'Schnappschüsse & Verlauf',
        body: "Speichere benannte Schnappschüsse für Varianten, springe frei durch 100 Schritte und erstelle beliebige virtuelle Kopien (⌘') ohne Dateien zu duplizieren.",
      },
      optics: {
        title: 'Optik & gerade Linien',
        body: 'Setze Keystone-Hilfslinien auf Architektur, richte Horizonte automatisch aus und korrigiere Verzeichnung, Farbsäume und Moiré.',
      },
      c1: {
        title: 'Capture-One-Import',
        body: 'Übernimm bestehende Capture-One-Kataloge und Ordnerstrukturen, um Mirume direkt an deinem echten Archiv auszuprobieren.',
      },
      lang: {
        title: 'Deutsch & Englisch',
        body: 'Komplett auf Deutsch und Englisch gestaltet, mit den gewohnten Datums- und Zahlenformaten deines Macs.',
      },
    },
    shortcuts: {
      eyebrow: '06 — Kurzbefehle',
      title: 'Eine Hand auf der Tastatur.',
      body: 'Vertraute Einzeltasten nach dem Vorbild von Lightroom, Capture One und Schnittprogrammen. Drücke jederzeit ⌘/ oder ? in Mirume.',
      cats: {
        culling: 'Sichten',
        editing: 'Bearbeiten',
        video: 'Video',
        tabs: 'Tabs & Splits',
        grid: 'Übersicht',
      },
      items: {
        culling: [
          ['Vorheriges / Nächstes Bild', ['←', '→', 'Leertaste'], '/'],
          ['Vorheriger / Nächster Tag', ['⌥↑', '⌥↓'], '/'],
          ['1 bis 5 Sterne vergeben', ['1–5']],
          ['Bewertung entfernen', ['0', 'U'], '/'],
          ['Ablehnen', ['X']],
          ['Bewertung erhöhen', ['↑']],
          ['RAW/JPG oder LOG/709 umschalten', ['↓']],
          ['Zoom Anpassen ↔ 100 %', ['Z']],
          ['Virtuelle Kopie erstellen', ["⌘'"]],
          ['Viewer schließen', ['Esc']],
        ],
        editing: [
          ['Vorher / Nachher umschalten', ['\\']],
          ['Split- / Wischvergleich wechseln', ['Y', '⌘Y'], '/'],
          ['Direkt im Bild zuschneiden', ['C']],
          ['Belichtungswarnung', ['W']],
          ['Fokus-Peaking anzeigen', ['P']],
          ['Maske anzeigen (aktive Ebene)', ['M']],
          ['Pinsel kleiner / größer', ['[', ']'], '/'],
          ['Feinjustierung am Regler', ['⌥-Ziehen', '⌥-Scroll'], '/'],
          ['Regler zurücksetzen', ['Doppelklick']],
          ['Kopieren / Einfügen / Selektiv', ['⇧⌘C', '⇧⌘V', '⌥⇧⌘V'], '/'],
          ['Bearbeiten-Leiste umschalten', ['E']],
          ['Foto oder Video exportieren…', ['⌘E']],
        ],
        video: [
          ['Abspielen / Pause', ['Leertaste']],
          ['Shuttle Rückwärts / Stopp / Vorwärts', ['J', 'K', 'L'], '/'],
          ['Zurück / Vor springen', [',', '.', '⌘←', '⌘→'], '/'],
          ['1 Bild zurück / vor', ['<', '>'], '/'],
          ['Ton stummschalten', ['M']],
          ['LOG / Rec.709 Ansicht umschalten', ['↓']],
        ],
        tabs: [
          ['Neuer Tab', ['⌘T']],
          ['Geschlossenen Tab wiederherstellen', ['⇧⌘T']],
          ['Tab / Fenster schließen', ['⌘W', '⇧⌘W'], '/'],
          ['Nächster / Vorheriger Tab', ['⌃Tab', '⌃⇧Tab'], '/'],
          ['Tab 1–9 wählen', ['⌘1–9']],
          ['Ansicht rechts teilen', ['⌘\\']],
          ['Ansicht unten teilen', ['⇧⌘\\']],
          ['Nachbarbereich fokussieren', ['⌥⌘←', '⌥⌘→', '⌥⌘↑', '⌥⌘↓'], '/'],
          ['Fokus-Modus im Fenster', ['⇧F']],
          ['Neues Fenster / Neues Projekt', ['⌘N', '⇧⌘N'], '/'],
        ],
        grid: [
          ['Im Vollbild-Viewer öffnen', ['Leertaste', 'Return'], '/'],
          ['Inspektor umschalten', ['I', '⌘I'], '/'],
          ['Bearbeiten-Leiste umschalten', ['E']],
          ['Fenster-Vollbild', ['F']],
          ['Nach Dateinamen suchen', ['⌘F']],
          ['Bildnotiz schreiben', ['T']],
          ['Vorher / Nachher auf Auswahl', ['\\']],
          ['In Papierkorb-Ablage legen', ['⌫']],
          ['Aus Mediathek entfernen', ['⌘⌫']],
          ['Kurzbefehle öffnen', ['⌘/', '?'], '/'],
        ],
      },
    },
    faq: {
      eyebrow: 'Fragen',
      title: 'Bevor du dein Archiv verbindest.',
      q1: 'Verändert Mirume jemals meine RAW- oder Videodateien?',
      a1: 'Nein. Quelldateien werden ausschließlich lesend geöffnet — Mirume bettet keine Metadaten ein, benennt nichts um und legt keine Proxies neben deine Originale. Automatisierte Tests prüfen nach jeder Sitzung, dass alle Quelldateien unverändert bleiben.',
      q2: 'Wo werden meine Bewertungen und Bearbeitungen gespeichert?',
      a2: 'In einer lokalen SQLite-Datenbank sowie optional in Lightroom-kompatiblen .xmp-Sidecars neben den Bildern. Bestehende XMP-Metadaten anderer Programme bleiben erhalten.',
      q3: 'Wie funktioniert die LOG-Vorschau ohne Proxy-Dateien?',
      a3: 'Mirume erkennt gängige Kamera-LOG-Profile automatisch und wendet auf dem Bildschirm eine Echtzeit-Rec.709-GPU-Konvertierung an. Es wird nichts neu kodiert, solange du nicht ausdrücklich nach HEVC oder ProRes 422 exportierst.',
      q4: 'Brauche ich Immich für Mirume?',
      a4: 'Nein. Mirume funktioniert ganz normal mit lokalen Ordnern, externen SSDs, Speicherkarten und gemounteten NAS-Freigaben. Immich ist völlig optional — praktisch für Alben, schnelle Vorschauen über langsamere Verbindungen und automatische Stacks.',
      q5: 'Gibt es ein Konto, Telemetrie oder ein Abo?',
      a5: 'Nichts davon. Mirume ist kostenlose Open-Source-Software unter der MIT-Lizenz. Alles — RAW-Entwicklung, KI-Masken, Gesichtserkennung und Look übertragen — läuft lokal auf deinem Mac.',
      q6: 'Welchen Mac brauche ich und wie ist die App gebaut?',
      a6: 'Einen Mac mit Apple Silicon und macOS 27.0 oder neuer. Mirume ist nativ in Swift mit AppKit, Metal und Core Image (16-Bit Display P3) geschrieben. Zum Bauen aus dem Quellcode genügen Xcode (Swift 6) und XcodeGen.',
    },
    close: {
      eyebrow: 'Open Source · MIT-Lizenz',
      title: 'Deine eigene <span class="serif-i">Dunkelkammer.</span>',
      lede: 'Kostenlos, Open Source und nativ für Apple Silicon Macs gebaut. Klone das Repository und baue Mirume.app in wenigen Minuten.',
      ctaGithub: 'Auf GitHub öffnen',
      ctaDocs: 'README lesen',
      termTitle: 'Terminal — Mirume.app bauen',
      copy: 'Kopieren',
      copied: 'Kopiert',
    },
    footer: {
      luts: 'Film-LUTs von',
    },
  },
};
