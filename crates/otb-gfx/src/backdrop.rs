//! `Windows.UI.Composition` vivid backdrop effect graph using official `windows` interop traits.
//!
//! Replaces `native/src/gfx/BackdropEffect.cpp` (226 lines of manual COM/vtable boilerplate and
//! escaping raw matrix pointers, fixing §6.2 #11).

use std::collections::VecDeque;

use windows::Foundation::PropertyValue;
use windows::Graphics::Effects::{IGraphicsEffect, IGraphicsEffect_Impl, IGraphicsEffectSource, IGraphicsEffectSource_Impl};
use windows::UI::Composition::{
    CompositionBrush, CompositionEffectFactory, CompositionEffectSourceParameter, Compositor,
};
use windows::Win32::Foundation::{E_BOUNDS, E_INVALIDARG};
use windows::Win32::Graphics::Direct2D::{CLSID_D2D1ColorMatrix, CLSID_D2D1GaussianBlur};
use windows::Win32::System::WinRT::Graphics::Direct2D::{
    GRAPHICS_EFFECT_PROPERTY_MAPPING, GRAPHICS_EFFECT_PROPERTY_MAPPING_UNKNOWN,
    IGraphicsEffectD2D1Interop, IGraphicsEffectD2D1Interop_Impl,
};
use windows::core::{GUID, HSTRING, Interface, PCWSTR, Result as WinResult, implement};

const FACTORY_CACHE_LIMIT: usize = 8;

#[derive(Clone)]
enum EffectProperty {
    Float(f32),
    UInt32(u32),
    Bool(bool),
    Matrix5x4([f32; 20]),
}

#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct D2dEffectNode {
    name: HSTRING,
    clsid: GUID,
    properties: Vec<EffectProperty>,
    source: IGraphicsEffectSource,
}

impl IGraphicsEffect_Impl for D2dEffectNode_Impl {
    fn Name(&self) -> WinResult<HSTRING> {
        Ok(self.name.clone())
    }

    fn SetName(&self, _value: &HSTRING) -> WinResult<()> {
        Ok(())
    }
}

impl IGraphicsEffectSource_Impl for D2dEffectNode_Impl {}

impl IGraphicsEffectD2D1Interop_Impl for D2dEffectNode_Impl {
    fn GetEffectId(&self) -> WinResult<GUID> {
        Ok(self.clsid)
    }

    fn GetNamedPropertyMapping(
        &self,
        _name: &PCWSTR,
        _index: *mut u32,
        mapping: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING,
    ) -> WinResult<()> {
        if !mapping.is_null() {
            // SAFETY: caller supplies a valid pointer for `mapping` per COM contract.
            unsafe {
                *mapping = GRAPHICS_EFFECT_PROPERTY_MAPPING_UNKNOWN;
            }
        }
        Err(E_INVALIDARG.into())
    }

    fn GetPropertyCount(&self) -> WinResult<u32> {
        Ok(self.properties.len() as u32)
    }

    fn GetProperty(&self, index: u32) -> WinResult<windows::Foundation::IPropertyValue> {
        let Some(prop) = self.properties.get(index as usize) else {
            return Err(E_BOUNDS.into());
        };
        let inspectable = match prop {
            EffectProperty::Float(v) => PropertyValue::CreateSingle(*v)?,
            EffectProperty::UInt32(v) => PropertyValue::CreateUInt32(*v)?,
            EffectProperty::Bool(v) => PropertyValue::CreateBoolean(*v)?,
            EffectProperty::Matrix5x4(m) => PropertyValue::CreateSingleArray(m)?,
        };
        inspectable.cast()
    }

    fn GetSource(&self, index: u32) -> WinResult<IGraphicsEffectSource> {
        if index != 0 {
            return Err(E_BOUNDS.into());
        }
        Ok(self.source.clone())
    }

    fn GetSourceCount(&self) -> WinResult<u32> {
        Ok(1)
    }
}

/// Bounded LRU cache of `CompositionEffectFactory` instances (`BackdropEffect.cpp:187-224`).
#[derive(Default)]
pub struct BackdropEffectCache {
    entries: VecDeque<((i32, i32), CompositionEffectFactory)>,
}

impl BackdropEffectCache {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Builds or reuses a `CompositionEffectBrush` applying Gaussian blur (`blur > 0.5`) and saturation lift.
    pub fn vivid_backdrop(
        &mut self,
        compositor: &Compositor,
        backdrop: &CompositionBrush,
        blur: f32,
        saturation: f32,
    ) -> WinResult<CompositionBrush> {
        let key = ((blur * 10.0) as i32, (saturation * 100.0) as i32);
        let factory = if let Some(pos) = self.entries.iter().position(|(k, _)| *k == key) {
            let entry = self.entries.remove(pos).unwrap();
            self.entries.push_front(entry);
            self.entries.front().unwrap().1.clone()
        } else {
            let factory = build_vivid_factory(compositor, blur, saturation)?;
            self.entries.push_front((key, factory.clone()));
            if self.entries.len() > FACTORY_CACHE_LIMIT {
                self.entries.pop_back();
            }
            factory
        };

        let brush = factory.CreateBrush()?;
        brush.SetSourceParameter(&HSTRING::from("Backdrop"), backdrop)?;
        brush.cast()
    }
}

/// The frosted glass's backdrop (`backdrop-filter: blur(12px) saturate(1.18) contrast(1.03)`, the note-taking app's
/// frosted mode): the system's host backdrop gives the frost, this lifts its colour and contrast a little.
pub const FROSTED_SATURATION: f32 = 1.18;
pub const FROSTED_CONTRAST: f32 = 1.03;

fn build_vivid_factory(
    compositor: &Compositor,
    blur: f32,
    saturation: f32,
) -> WinResult<CompositionEffectFactory> {
    let source_param = CompositionEffectSourceParameter::Create(&HSTRING::from("Backdrop"))?;
    let param_source: IGraphicsEffectSource = source_param.cast()?;

    // BackdropEffect.cpp:161-162 — skip Gaussian blur pass when radius <= 0.5 px.
    let color_input: IGraphicsEffectSource = if blur > 0.5 {
        let blur_node = D2dEffectNode {
            name: HSTRING::from("Soft"),
            clsid: CLSID_D2D1GaussianBlur,
            properties: vec![
                EffectProperty::Float(blur),
                EffectProperty::UInt32(0), // optimization: speed
                EffectProperty::UInt32(1), // border mode: hard
            ],
            source: param_source,
        };
        let blur_effect: IGraphicsEffect = blur_node.into();
        blur_effect.cast()?
    } else {
        param_source
    };

    // BackdropEffect.cpp:164-168 — Rec.709 saturation matrix (owns [f32; 20] by value, no stack pointer escape), then
    // the frosted glass's slight contrast (`contrast(1.03)`: k·c + (1 − k)/2 on each colour).
    let k = FROSTED_CONTRAST;
    let r = 0.213 * (1.0 - saturation) * k;
    let g = 0.715 * (1.0 - saturation) * k;
    let b = 0.072 * (1.0 - saturation) * k;
    let s = saturation * k;
    let lift = (1.0 - k) / 2.0;
    let matrix: [f32; 20] = [
        r + s,
        r,
        r,
        0.0,
        g,
        g + s,
        g,
        0.0,
        b,
        b,
        b + s,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        lift,
        lift,
        lift,
        0.0,
    ];

    let vivid_node = D2dEffectNode {
        name: HSTRING::from("Vivid"),
        clsid: CLSID_D2D1ColorMatrix,
        properties: vec![
            EffectProperty::Matrix5x4(matrix),
            EffectProperty::UInt32(1), // premultiplied alpha
            EffectProperty::Bool(true), // clamp output
        ],
        source: color_input,
    };
    let vivid_effect: IGraphicsEffect = vivid_node.into();
    compositor.CreateEffectFactory(&vivid_effect)
}
