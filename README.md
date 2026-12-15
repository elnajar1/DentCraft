<p align="center">
  <img src="docs/assets/banner.png" alt="DentCraft: open-source dental CAD by Dr. Mahmoud ElNajar, supported by 4K Dental Models" width="100%" />
</p>

<p align="center">
  <a href="https://github.com/elnajar1/DentCraft/actions/workflows/ci.yml"><img src="https://github.com/elnajar1/DentCraft/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI" /></a>
  <a href="#licence"><img src="https://img.shields.io/badge/licence-MIT%20OR%20Apache--2.0-151514?style=flat" alt="Licence: MIT OR Apache-2.0" /></a>
  <img src="https://img.shields.io/badge/built%20with-Rust-cba360?style=flat&logo=rust&logoColor=white" alt="Built with Rust" />
  <img src="https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20Linux-5f5a51?style=flat" alt="Windows, macOS and Linux" />
  <img src="https://img.shields.io/badge/status-early%20development-7d5c22?style=flat" alt="Status: early development" />
  <a href="https://github.com/elnajar1/DentCraft/releases/tag/v0.2.1"><img src="https://img.shields.io/github/v/release/elnajar1/DentCraft?include_prereleases&style=flat&color=3a88ee&label=download" alt="Download DentCraft" /></a>
</p>

<p align="center">
  <b>Your anatomy. Your workflow. An open foundation.</b><br />
  Open-source dental CAD with a focused crown-design workspace, your own tooth libraries,
  and a guided path from preparation to STL.
</p>

<p align="center">
  <a href="https://github.com/elnajar1/DentCraft/releases/tag/v0.2.1"><b>Download 0.2.1 for Windows</b></a> ·
  <a href="CHANGELOG.md">What's new</a> · <a href="ROADMAP.md">Roadmap</a>
</p>

## Built around the crown

**Keep the anatomy you chose.** Imported library teeth retain their millimetre scale instead of
being stretched to textbook proportions. DentCraft seats the tooth, adapts the cervical region,
and reports extra lift or a fallback so you can review the result.

**Give the design room to breathe.** A floating wizard, compact toolbar and Objects panel put
the model at the centre. Pin the Expert strip, select design parts, and apply settings across
teeth with one undoable operation.

**See what the geometry is doing.** Follow the margin, inspect the insertion axis, section the
inner surface and review material thickness. Geometry uses double precision; automated tests
include tilted, noisy preparations and true 3D distances inside triangles.

## Screenshots

### Follow tooth 36 from the scan to the contact map

<p align="center">
  <img src="docs/assets/demo-case-36.png" alt="Crown 36 fitted in DentCraft on a scanned demo case using a user-supplied tooth library" width="100%" />
</p>

A scanned demo case rendered in DentCraft with the owner's tooth library. The library scale is
retained, with local cervical adaptation. The interface reports the additional **1.15 mm lift**
needed for this fit; occlusion still requires review. This is a development example, not a
clinically approved restoration. Published with owner-confirmed permission for the displayed
case and library; [image provenance](docs/assets/README.md).

Start at the blue line in the first frame. It follows the preparation through the next three
views, making it possible to compare the insertion path, the inside of the restoration and the
seated library tooth on the same scanned die. Open any image for the full workspace.

| Trace the finish line | Choose the insertion path |
|---|---|
| [![Editable blue margin on the scanned lower molar](docs/assets/demo-011-margin.png)](docs/assets/demo-011-margin.png) | [![Insertion arrow over the prepared molar in facial view](docs/assets/demo-011-axis.png)](docs/assets/demo-011-axis.png) |
| The editable margin measures **32.11 mm** around the preparation. | The selected axis is **13.6°** from occlusal. The panel reports **0.00 mm²** of undercut at this angle. |
| **Inspect the fitting surface** | **Seat the library molar** |
| [![Section through the orange inner surface and preparation margin](docs/assets/demo-011-inner.png)](docs/assets/demo-011-inner.png) | [![Facial view of the seated crown with its placement settings](docs/assets/demo-011-anatomy.png)](docs/assets/demo-011-anatomy.png) |
| The section exposes the fitting surface. The cement gap is set to **0.030 mm** and the seal width to **0.80 mm**. | Width, depth and height are each set to **100%**. The placement panel records the **1.15 mm** lift. |

**Review the contacts.** The workspace lets you inspect the opposing jaw, either
neighbour, or all three together. When contact adaptation would fold the crown,
DentCraft keeps the original crown, shows the combined distance map, and displays a
review note rather than blocking with an error.

[![Combined contact map of crown 36 showing the fallback review note without an error banner](docs/assets/demo-011-contacts.png)](docs/assets/demo-011-contacts.png)

### The workspace on generated geometry

<p align="center">
  <img src="docs/assets/screenshot-dark.png" alt="DentCraft 0.2.1 crown design: floating Anatomy wizard, Objects panel and pinned Expert navigation" width="100%" />
</p>

<p align="center"><i>The actual 0.2.1 workspace. This synthetic gallery uses a procedural preparation
generated by DentCraft, with its built-in parametric anatomy. No patient data or external tooth library is shown.</i></p>

<details>
<summary>See the light workspace</summary>
<img src="docs/assets/screenshot-light.png" alt="The same generated crown-design case in DentCraft's light theme" width="100%" />
</details>

### Designing a crown, step by step

| Margin line | Insertion axis and undercuts |
|---|---|
| <img src="docs/assets/workflow-margin.png" alt="Margin step: one click traces the margin on the finish line, with draggable control points" /> | <img src="docs/assets/workflow-axis.png" alt="Insertion axis step: the axis arrow with its handle and the undercut map in millimetres" /> |
| **Inner surface (section view)** | **Built-in parametric crown anatomy** |
| <img src="docs/assets/workflow-inner.png" alt="Inner surface step in a section view: the cement gap over the die" /> | <img src="docs/assets/workflow-crown.png" alt="Anatomy step: a library molar fitted to the margin with the minimum material thickness" /> |

<p align="center"><i>A synthetic preparation made by DentCraft's test generator. The crown is
exported as a closed STL: 0.08 mm at the margin, the material's minimum thickness everywhere else.</i></p>

<p align="center">
  <a href="#the-design-workflow">Workflow</a> ·
  <a href="#build-from-source">Build</a> ·
  <a href="ROADMAP.md">Roadmap</a> ·
  <a href="CONTRIBUTING.md">Contribute</a> ·
  <a href="#about">About</a> ·
  <a href="#بالعربي">العربية</a>
</p>

---

> [!IMPORTANT]
> **DentCraft is in early development.** It is not yet ready for production work and is not a
> cleared or certified medical device. Every design must be checked by a qualified dental
> professional before clinical use.

## Why DentCraft

From the first margin point to the exported crown, every design decision deserves a clear place
in the workspace. DentCraft brings that process into an open, inspectable tool built by people
who work in dentistry—and shaped by the technicians, clinicians and developers who use it.

| | |
|---|---|
| 🦷 **The workflow you know** | A guided crown-design path: margin, insertion axis, cement gap, anatomy, contacts, thickness and export. Focused tools with visible feedback. |
| 🎯 **Precision you can inspect** | Double-precision geometry, regression tests for difficult inputs, and design limits taken from the material you choose. |
| 🛡️ **Recovery built in** | Memory-safe Rust, guarded background jobs, autosave and recovery prompts help protect the workflow. |
| 💻 **Runs everywhere** | One codebase for Windows, macOS and Linux, plus a headless command line (browser build planned). |
| ⚡ **Local design tools** | Margin detection, insertion-axis estimation and crown fitting run on your own machine. Broader automation is on the roadmap. |
| 🌍 **Open and multilingual** | Free to use, study and improve under MIT OR Apache-2.0. Right-to-left languages, including Arabic, are on the roadmap. |

## The design workflow

A case lists the teeth to restore and the restoration on each. DentCraft builds the plan from that:
shared steps first, then the steps each restoration needs, tooth by tooth.

**Single crowns are the supported end-to-end workflow in 0.2.1.** The table below describes the
workflow model; it does not mean every restoration type is implemented. Bridges, pontics,
copings, inlays, onlays and veneers remain on the [roadmap](ROADMAP.md).

| # | Step | Crown | Coping | Inlay / Onlay | Veneer | Pontic |
|---|---|:-:|:-:|:-:|:-:|:-:|
| 1 | Scans | ● | ● | ● | ● | ● |
| 2 | Orientation *(optional)* | ● | ● | ● | ● | ● |
| 3 | Margin line | ● | ● | ● | ● | |
| 4 | Insertion axis | ● | ● | ● | ● | |
| 5 | Inner surface (cement gap) | ● | ● | ● | ● | |
| 6 | Anatomy | ● | | ● | ● | ● |
| 7 | Pontic base | | | | | ● |
| 8 | Occlusion & contacts *(optional)* | ● | | ● | | ● |
| 9 | Sculpt *(optional)* | ● | ● | ● | ● | ● |
| 10 | Connectors *(bridges)* | ● | ● | | | ● |
| 11 | Minimum thickness | ● | ● | ● | ● | ● |
| 12 | Finish & export | ● | ● | ● | ● | ● |

Material presets (zirconia, lithium disilicate, PMMA, wax) set the cement gap, margin seal,
minimum thickness and connector size. Teeth use FDI notation (ISO 3950).

## Download

**[DentCraft 0.2.1 for Windows](https://github.com/elnajar1/DentCraft/releases/tag/v0.2.1)**: a single
`.exe` with nothing to install. The prerelease includes a separate command-line executable and
SHA-256 checksums. It designs a single crown from margin to STL; see the
[changelog](CHANGELOG.md) for what's in it and its known limitations. macOS and Linux users build
from source below.

## Build from source

Install a recent stable [Rust](https://rustup.rs) toolchain, then:

```sh
git clone https://github.com/elnajar1/DentCraft.git
cd DentCraft
cargo run --release -p dentcraft                  # desktop app
cargo run --release -p dentcraft-cli -- --help    # command line
cargo run --release -p dentcraft-cli -- mcp       # local MCP server for AI agents
cargo test --workspace
```

Linux needs the usual GUI development packages (`libxkbcommon-dev`, `libgtk-3-dev`).

For driving DentCraft from Claude Desktop, Antigravity or other MCP clients (100 % local, no cloud uploads), see [docs/mcp.md](docs/mcp.md).

## Code map

| Crate | Role |
|---|---|
| [`dentcraft-mesh`](crates/dentcraft-mesh) | Triangle mesh, topology, queries and repair |
| [`dentcraft-io`](crates/dentcraft-io) | STL, PLY and OBJ import and export |
| [`dentcraft-case`](crates/dentcraft-case) | Case model: teeth (FDI), restorations, bridges, scans, materials |
| [`dentcraft-workflow`](crates/dentcraft-workflow) | The design wizard: steps per restoration and session state |
| [`dentcraft-anatomy`](crates/dentcraft-anatomy) | Parametric tooth library, user tooth libraries and set-up import |
| [`dentcraft-design`](crates/dentcraft-design) | Orientation, margin detection, insertion axis, inner surface, crown & contacts |
| [`dentcraft-render`](crates/dentcraft-render) | wgpu mesh renderer for the desktop app and headless screenshots |
| [`dentcraft-mcp`](crates/dentcraft-mcp) | Embedded local MCP server (`dentcraft-cli mcp`) for AI-driven workflows |
| [`dentcraft-cli`](crates/dentcraft-cli) | Headless command line and MCP entrypoint |
| [`dentcraft`](crates/dentcraft) | Desktop application (egui + wgpu) |

## Contributing

Dental technicians, dentists, students and developers are all welcome. Start with
[CONTRIBUTING.md](CONTRIBUTING.md); the clean-room rules in [AGENTS.md](AGENTS.md) apply to every
change. Technicians can help most by describing how they design a case today: open a
[workflow request](https://github.com/elnajar1/DentCraft/issues/new?template=workflow_request.yml).
Never share patient data.

If you use DentCraft in research or teaching, please cite it ([CITATION.cff](CITATION.cff)).

## About

DentCraft is created and maintained by **[Dr. Mahmoud ElNajar](https://github.com/elnajar1)**
and supported by **[4K Dental Models](https://4kdental.com)**, a maker of artificial teeth and
endodontic training models for dental students and residents.

<p align="center">
  <a href="https://4kdental.com">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/sponsor-4k-dark.png" />
      <img src="docs/assets/sponsor-4k-light.png" alt="Supported by 4K Dental Models" width="440" />
    </picture>
  </a>
</p>

## Licence

DentCraft is free and open source, licensed under either of [MIT](LICENSE-MIT) or
[Apache-2.0](LICENSE-APACHE) at your option. See [NOTICE](NOTICE).

DentCraft is independent and is not affiliated with, sponsored by or endorsed by any dental CAD
vendor. Product names appear only to describe compatibility.

---

<div dir="rtl">

## بالعربي

**تشريحك. أسلوب شغلك. وأساس مفتوح للتطوير.**

**DentCraft** برنامج مفتوح المصدر لتصميم التركيبات السنية (Dental CAD)، مكتوب بلغة Rust، مجاني
بالكامل بدون رصيد وحدات وبيشتغل محلياً بالكامل على جهازك بدون رفع بيانات المرضى للسحابة.
بيركّز حالياً على تصميم الكراون من التحضير لملف STL: واجهة أوسع للموديل، مكتبة أسنانك
بمقياسها الأصلي، تعديل موضعي عند العنق، خريطة كونتاكت أوضح بدون رسائل خطأ تعطل الشغل،
وسيرفر MCP مدمج (`dentcraft-cli mcp`) لتشغيل البرنامج عبر وكلاء الذكاء الاصطناعي محلياً.

نسخة Windows جاهزة للتحميل، وmacOS وLinux متاحين بالبناء من المصدر. البرنامج مجاني للجميع؛
الجسور وباقي أنواع التركيبات لسه ضمن خطة التطوير.

صمّم البرنامج ويطوّره **د. محمود النجار**، بدعم من **[4K Dental Models](https://4kdental.com)**.

البرنامج لسه في مرحلة التطوير المبكرة، ومش جهاز طبي معتمد. أي تصميم لازم يراجعه متخصص قبل
استخدامه إكلينيكيًا. مساهماتك وملاحظاتك كفني أسنان أو طبيب مرحّب بيها جدًا.

</div>
