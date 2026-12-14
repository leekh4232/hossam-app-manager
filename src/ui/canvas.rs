//! Direct2D 그리기. 좌표는 모두 DIP(배율 100% 기준 픽셀)다.

use std::{collections::HashMap, rc::Rc};

use windows::{
    Win32::{
        Foundation::{D2DERR_RECREATE_TARGET, HWND, RECT},
        Graphics::{
            Direct2D::{
                Common::{
                    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED,
                    D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
                },
                D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_CLIP,
                D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
                D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_ROUNDED_RECT,
                D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget,
                ID2D1SolidColorBrush,
            },
            DirectWrite::{
                DWRITE_FACTORY_TYPE_ISOLATED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS,
                DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                DWRITE_WORD_WRAPPING_EMERGENCY_BREAK, DWRITE_WORD_WRAPPING_NO_WRAP,
                DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
            },
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        },
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::GetClientRect},
    },
    core::{BOOL, HSTRING, Result, w},
};

use super::icons::Pixels;

pub type Rect = D2D_RECT_F;
pub type Color = D2D1_COLOR_F;

pub fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect {
        left: x,
        top: y,
        right: x + width,
        bottom: y + height,
    }
}

pub fn contains(area: &Rect, x: f32, y: f32) -> bool {
    x >= area.left && x < area.right && y >= area.top && y < area.bottom
}

pub fn rgb(value: u32) -> Color {
    let part = |shift: u32| ((value >> shift) & 0xff) as f32 / 255.0;
    Color {
        r: part(16),
        g: part(8),
        b: part(0),
        a: 1.0,
    }
}

#[derive(Clone, Copy)]
pub enum Font {
    Body,
    Strong,
    /// 작은 제목.
    Label,
    Note,
    Small,
    Title,
    Icon,
    IconSmall,
    IconLarge,
    /// 경로나 실행 인자처럼 글자 하나하나를 구분해야 하는 글.
    Code,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// 창들이 함께 쓰는 그리기 도구.
pub struct Gfx {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    formats: Vec<IDWriteTextFormat>,
    /// 검색창 같은 Windows 기본 컨트롤도 같은 글꼴을 쓴다.
    text_font: HSTRING,
}

impl Gfx {
    pub fn new() -> Result<Rc<Self>> {
        // SAFETY: 인자로 넘기는 값은 호출이 끝날 때까지 살아 있다.
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_ISOLATED)?;
            // 앞의 글꼴은 Windows 11에만 있다.
            let text_font = pick(&dwrite, &["Segoe UI Variable Text", "Segoe UI"])?;
            let icon_font = pick(&dwrite, &["Segoe Fluent Icons", "Segoe MDL2 Assets"])?;
            let code_font = pick(&dwrite, &["Cascadia Mono", "Consolas"])?;
            let normal = DWRITE_FONT_WEIGHT_NORMAL;
            let bold = DWRITE_FONT_WEIGHT_SEMI_BOLD;
            // Font의 순서와 같아야 한다.
            let formats = [
                (&text_font, normal, 14.0),
                (&text_font, bold, 14.0),
                (&text_font, bold, 13.0),
                (&text_font, normal, 13.0),
                (&text_font, normal, 12.0),
                (&text_font, bold, 24.0),
                (&icon_font, normal, 16.0),
                (&icon_font, normal, 10.0),
                (&icon_font, normal, 20.0),
                (&code_font, normal, 13.0),
            ]
            .into_iter()
            .map(|(family, weight, size)| format(&dwrite, family, weight, size))
            .collect::<Result<_>>()?;
            Ok(Rc::new(Self {
                d2d,
                dwrite,
                formats,
                text_font,
            }))
        }
    }
}

/// 설치된 첫 글꼴을 고른다.
unsafe fn pick(dwrite: &IDWriteFactory, names: &[&str]) -> Result<HSTRING> {
    // SAFETY: 출력 변수는 호출이 끝날 때까지 살아 있다.
    unsafe {
        let mut fonts = None;
        dwrite.GetSystemFontCollection(&mut fonts, false)?;
        for name in names {
            let (mut index, mut exists) = (0, BOOL(0));
            let name = HSTRING::from(*name);
            if let Some(fonts) = &fonts {
                fonts.FindFamilyName(&name, &mut index, &mut exists)?;
            }
            if exists.as_bool() {
                return Ok(name);
            }
        }
        Ok(HSTRING::from(names[names.len() - 1]))
    }
}

unsafe fn format(
    dwrite: &IDWriteFactory,
    family: &HSTRING,
    weight: DWRITE_FONT_WEIGHT,
    size: f32,
) -> Result<IDWriteTextFormat> {
    // SAFETY: 문자열은 호출이 끝날 때까지 살아 있다.
    unsafe {
        let format = dwrite.CreateTextFormat(
            family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("ko-KR"),
        )?;
        let dots = dwrite.CreateEllipsisTrimmingSign(&format)?;
        let trimming = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            ..Default::default()
        };
        format.SetTrimming(&trimming, &dots)?;
        Ok(format)
    }
}

/// 창 하나의 그림판. 숨긴 창은 `release()`로 메모리를 돌려준다.
pub struct Canvas {
    gfx: Rc<Gfx>,
    hwnd: HWND,
    target: Option<Target>,
}

struct Target {
    inner: ID2D1HwndRenderTarget,
    brush: ID2D1SolidColorBrush,
    bitmaps: HashMap<String, ID2D1Bitmap>,
}

impl Canvas {
    pub fn new(gfx: Rc<Gfx>, hwnd: HWND) -> Self {
        Self {
            gfx,
            hwnd,
            target: None,
        }
    }

    pub fn release(&mut self) {
        self.target = None;
    }

    /// 글꼴 캐시까지 비우려면 그리기 도구를 통째로 바꿔야 한다.
    pub fn replace_gfx(&mut self, gfx: Rc<Gfx>) {
        self.target = None;
        self.gfx = gfx;
    }

    pub fn scale(&self) -> f32 {
        scale(self.hwnd)
    }

    pub fn text_font(&self) -> HSTRING {
        self.gfx.text_font.clone()
    }

    /// 창 안쪽의 너비와 높이.
    pub fn size(&self) -> (f32, f32) {
        let area = client(self.hwnd);
        let scale = self.scale();
        (area.right as f32 / scale, area.bottom as f32 / scale)
    }

    pub fn begin(&mut self, background: Color) -> Result<()> {
        let area = client(self.hwnd);
        let pixels = D2D_SIZE_U {
            width: area.right.max(1) as u32,
            height: area.bottom.max(1) as u32,
        };
        let dpi = self.scale() * 96.0;
        // SAFETY: 창은 이 그림판보다 오래 살고, 같은 스레드에서만 그린다.
        unsafe {
            if self.target.is_none() {
                // 정지 화면 위주라 그래픽 카드를 쓰지 않는다. 카드를 쓰면 드라이버가 메모리를 크게 차지한다.
                let inner = self.gfx.d2d.CreateHwndRenderTarget(
                    &D2D1_RENDER_TARGET_PROPERTIES {
                        r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_IGNORE,
                        },
                        ..Default::default()
                    },
                    &D2D1_HWND_RENDER_TARGET_PROPERTIES {
                        hwnd: self.hwnd,
                        pixelSize: pixels,
                        ..Default::default()
                    },
                )?;
                let brush = inner.CreateSolidColorBrush(&background, None)?;
                self.target = Some(Target {
                    inner,
                    brush,
                    bitmaps: HashMap::new(),
                });
            }
            if let Some(target) = &self.target {
                let now = target.inner.GetPixelSize();
                if (now.width, now.height) != (pixels.width, pixels.height) {
                    target.inner.Resize(&pixels)?;
                }
                target.inner.SetDpi(dpi, dpi);
                target.inner.BeginDraw();
                target.inner.Clear(Some(&background));
            }
        }
        Ok(())
    }

    /// 다시 그려야 하면 `true`.
    pub fn end(&mut self) -> bool {
        let Some(target) = &self.target else {
            return false;
        };
        // SAFETY: begin()과 짝을 이룬다.
        match unsafe { target.inner.EndDraw(None, None) } {
            Ok(()) => false,
            Err(error) => {
                self.target = None;
                error.code() == D2DERR_RECREATE_TARGET
            }
        }
    }

    fn with(&self, color: Color, draw: impl FnOnce(&Target)) {
        if let Some(target) = &self.target {
            // SAFETY: 같은 스레드에서 만든 붓이다.
            unsafe { target.brush.SetColor(&color) };
            draw(target);
        }
    }

    pub fn fill(&self, area: Rect, radius: f32, color: Color) {
        let shape = rounded(area, radius);
        // SAFETY: 구조체는 호출이 끝날 때까지 살아 있다. 아래 그리기 함수들도 같다.
        self.with(color, |t| unsafe {
            t.inner.FillRoundedRectangle(&shape, &t.brush)
        });
    }

    /// 선이 번지지 않게 안쪽으로 반 픽셀 들여 그린다.
    pub fn border(&self, area: Rect, radius: f32, width: f32, color: Color) {
        let half = width / 2.0;
        let shape = rounded(
            Rect {
                left: area.left + half,
                top: area.top + half,
                right: area.right - half,
                bottom: area.bottom - half,
            },
            radius,
        );
        self.with(color, |t| unsafe {
            t.inner.DrawRoundedRectangle(&shape, &t.brush, width, None)
        });
    }

    /// 한 줄 글. 세로로는 가운데에 놓고, 넘치면 말줄임표로 자른다.
    pub fn text(&self, text: &str, font: Font, area: Rect, color: Color, align: Align) {
        self.draw_text(text, font, area, color, align, false);
    }

    /// 자리 안에서 줄을 바꾸고 세로로 가운데에 놓는 작은 글.
    pub fn note(&self, text: &str, area: Rect, color: Color) {
        let height = self.height(text, Font::Note, area.right - area.left);
        let top = area.top + ((area.bottom - area.top - height) / 2.0).max(0.0);
        self.paragraph(text, Font::Note, Rect { top, ..area }, color);
    }

    /// 여러 줄 글. 위에서부터 채운다.
    pub fn paragraph(&self, text: &str, font: Font, area: Rect, color: Color) {
        self.draw_text(text, font, area, color, Align::Left, true);
    }

    fn draw_text(
        &self,
        text: &str,
        font: Font,
        area: Rect,
        color: Color,
        align: Align,
        wrap: bool,
    ) {
        let format = &self.gfx.formats[font as usize];
        let text: Vec<u16> = text.encode_utf16().collect();
        self.with(color, |t| unsafe {
            let _ = format.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = format.SetParagraphAlignment(if wrap {
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR
            } else {
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            });
            let _ = format.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_EMERGENCY_BREAK
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });
            t.inner.DrawText(
                &text,
                format,
                &area,
                &t.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        });
    }

    pub fn text_width(&self, text: &str, font: Font) -> f32 {
        self.measure(text, font, 4096.0, false).width.ceil()
    }

    /// `paragraph`로 그렸을 때의 높이.
    pub fn height(&self, text: &str, font: Font, width: f32) -> f32 {
        self.measure(text, font, width, true).height.ceil()
    }

    fn measure(&self, text: &str, font: Font, width: f32, wrap: bool) -> DWRITE_TEXT_METRICS {
        let text: Vec<u16> = text.encode_utf16().collect();
        let mut metrics = DWRITE_TEXT_METRICS::default();
        // SAFETY: 출력 변수는 호출이 끝날 때까지 살아 있다.
        unsafe {
            if let Ok(layout) = self.gfx.dwrite.CreateTextLayout(
                &text,
                &self.gfx.formats[font as usize],
                width,
                // 이보다 길면 끝이 …으로 잘린 높이가 나온다.
                100_000.0,
            ) {
                let _ = layout.SetWordWrapping(if wrap {
                    DWRITE_WORD_WRAPPING_EMERGENCY_BREAK
                } else {
                    DWRITE_WORD_WRAPPING_NO_WRAP
                });
                let _ = layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                let _ = layout.GetMetrics(&mut metrics);
            }
        }
        metrics
    }

    pub fn image(&mut self, id: &str, pixels: &Pixels, area: Rect) {
        let Some(target) = &mut self.target else {
            return;
        };
        if !target.bitmaps.contains_key(id) {
            let size = D2D_SIZE_U {
                width: pixels.size,
                height: pixels.size,
            };
            let properties = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            // SAFETY: 배열에는 size × size × 4바이트가 들어 있다(icons.rs에서 보장).
            let bitmap = unsafe {
                target.inner.CreateBitmap(
                    size,
                    Some(pixels.data.as_ptr().cast()),
                    pixels.size * 4,
                    &properties,
                )
            };
            let Ok(bitmap) = bitmap else { return };
            target.bitmaps.insert(id.to_string(), bitmap);
        }
        unsafe {
            target.inner.DrawBitmap(
                &target.bitmaps[id],
                Some(&area),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    }

    pub fn push_clip(&self, area: Rect) {
        if let Some(t) = &self.target {
            unsafe {
                t.inner
                    .PushAxisAlignedClip(&area, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE)
            };
        }
    }

    pub fn pop_clip(&self) {
        if let Some(t) = &self.target {
            unsafe { t.inner.PopAxisAlignedClip() };
        }
    }
}

fn rounded(area: Rect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: area,
        radiusX: radius,
        radiusY: radius,
    }
}

pub fn client(hwnd: HWND) -> RECT {
    let mut area = RECT::default();
    // SAFETY: 출력 변수는 호출이 끝날 때까지 살아 있다.
    let _ = unsafe { GetClientRect(hwnd, &mut area) };
    area
}

/// 화면 배율. 125%면 1.25다.
pub fn scale(hwnd: HWND) -> f32 {
    // SAFETY: 잘못된 창이면 0을 돌려준다.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}
