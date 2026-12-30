//! Instance, surface, device and allocator.

use std::ffi::{CStr, c_void};
use std::mem::ManuallyDrop;
use std::sync::Mutex;

use ash::{ext, khr, vk};
use gpu_allocator::vulkan::{Allocator, AllocatorCreateDesc};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};

use crate::{Error, Result};

const VALIDATION_LAYER: &CStr = c"VK_LAYER_KHRONOS_validation";

pub struct Context {
    /// Keeps the Vulkan loader library loaded for the context's lifetime.
    _entry: ash::Entry,
    pub instance: ash::Instance,
    debug: Option<(ext::debug_utils::Instance, vk::DebugUtilsMessengerEXT)>,
    pub surface_fn: khr::surface::Instance,
    pub surface: vk::SurfaceKHR,
    pub physical: vk::PhysicalDevice,
    pub device_name: String,
    pub limits: vk::PhysicalDeviceLimits,
    /// Anisotropic filtering is enabled.
    pub anisotropy: bool,
    pub device: ash::Device,
    pub queue_family: u32,
    pub queue: vk::Queue,
    pub swapchain_fn: khr::swapchain::Device,
    pub allocator: ManuallyDrop<Mutex<Allocator>>,
}

/// Picks up validation messages and routes them to `tracing`.
unsafe extern "system" fn debug_callback(
    severity: vk::DebugUtilsMessageSeverityFlagsEXT,
    _types: vk::DebugUtilsMessageTypeFlagsEXT,
    data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>,
    _user: *mut c_void,
) -> vk::Bool32 {
    // SAFETY: the loader passes a valid callback-data pointer whose message
    // is a NUL-terminated string for the duration of the call.
    let msg = unsafe { data.as_ref().and_then(|d| d.message_as_c_str()).map(|m| m.to_string_lossy().into_owned()).unwrap_or_default() };
    if severity.contains(vk::DebugUtilsMessageSeverityFlagsEXT::ERROR) {
        tracing::error!(target: "vulkan", "{msg}");
    } else if severity.contains(vk::DebugUtilsMessageSeverityFlagsEXT::WARNING) {
        tracing::warn!(target: "vulkan", "{msg}");
    } else {
        tracing::debug!(target: "vulkan", "{msg}");
    }
    vk::FALSE
}

impl Context {
    /// # Safety
    /// The handles must belong to a live window that outlives the context.
    pub unsafe fn new(display: RawDisplayHandle, window: RawWindowHandle, validation: bool, gpu_index: Option<usize>) -> Result<Self> {
        // SAFETY: loads the system Vulkan loader; no other Vulkan state exists yet.
        let entry = unsafe { ash::Entry::load() }.map_err(|e| Error::Init(format!("cannot load libvulkan: {e}")))?;

        let api = unsafe { entry.try_enumerate_instance_version()? }.unwrap_or(vk::API_VERSION_1_0);
        if api < vk::API_VERSION_1_3 {
            return Err(Error::Init(format!(
                "Vulkan 1.3 is required; the loader supports {}.{}",
                vk::api_version_major(api),
                vk::api_version_minor(api)
            )));
        }

        let mut extensions: Vec<*const i8> = vec![khr::surface::NAME.as_ptr()];
        match display {
            RawDisplayHandle::Wayland(_) => extensions.push(khr::wayland_surface::NAME.as_ptr()),
            RawDisplayHandle::Xlib(_) => extensions.push(khr::xlib_surface::NAME.as_ptr()),
            RawDisplayHandle::Xcb(_) => extensions.push(khr::xcb_surface::NAME.as_ptr()),
            other => return Err(Error::Init(format!("unsupported display server: {other:?}"))),
        }

        let available_layers = unsafe { entry.enumerate_instance_layer_properties()? };
        let has_validation = available_layers.iter().any(|l| l.layer_name_as_c_str() == Ok(VALIDATION_LAYER));
        let validation = validation && has_validation;
        if validation {
            extensions.push(ext::debug_utils::NAME.as_ptr());
        }
        let layers: Vec<*const i8> = if validation { vec![VALIDATION_LAYER.as_ptr()] } else { vec![] };

        let app = vk::ApplicationInfo::default()
            .application_name(c"Obsidian")
            .application_version(vk::make_api_version(0, 0, 1, 0))
            .engine_name(c"Obsidian")
            .engine_version(vk::make_api_version(0, 0, 1, 0))
            .api_version(vk::API_VERSION_1_3);
        let instance_info = vk::InstanceCreateInfo::default().application_info(&app).enabled_extension_names(&extensions).enabled_layer_names(&layers);
        let instance = unsafe { entry.create_instance(&instance_info, None)? };

        let debug = if validation {
            let f = ext::debug_utils::Instance::new(&entry, &instance);
            let info = vk::DebugUtilsMessengerCreateInfoEXT::default()
                .message_severity(
                    vk::DebugUtilsMessageSeverityFlagsEXT::ERROR | vk::DebugUtilsMessageSeverityFlagsEXT::WARNING | vk::DebugUtilsMessageSeverityFlagsEXT::INFO,
                )
                .message_type(vk::DebugUtilsMessageTypeFlagsEXT::GENERAL | vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION | vk::DebugUtilsMessageTypeFlagsEXT::PERFORMANCE)
                .pfn_user_callback(Some(debug_callback));
            let m = unsafe { f.create_debug_utils_messenger(&info, None)? };
            tracing::info!("Vulkan validation layer enabled");
            Some((f, m))
        } else {
            None
        };

        let surface = unsafe { create_surface(&entry, &instance, display, window)? };
        let surface_fn = khr::surface::Instance::new(&entry, &instance);

        // Device selection: Vulkan 1.3 with dynamic rendering and sync2, and a
        // queue family that does both graphics and present. Prefer discrete.
        let physicals = unsafe { instance.enumerate_physical_devices()? };
        let mut candidates = Vec::new();
        for (index, &pd) in physicals.iter().enumerate() {
            let props = unsafe { instance.get_physical_device_properties(pd) };
            let name = props.device_name_as_c_str().map(|c| c.to_string_lossy().into_owned()).unwrap_or_default();
            if props.api_version < vk::API_VERSION_1_3 {
                tracing::debug!(device = name, "skipped: no Vulkan 1.3");
                continue;
            }
            let mut f13 = vk::PhysicalDeviceVulkan13Features::default();
            let mut f2 = vk::PhysicalDeviceFeatures2::default().push_next(&mut f13);
            unsafe { instance.get_physical_device_features2(pd, &mut f2) };
            if f13.dynamic_rendering == vk::FALSE || f13.synchronization2 == vk::FALSE {
                tracing::debug!(device = name, "skipped: no dynamic rendering / synchronization2");
                continue;
            }
            let exts = unsafe { instance.enumerate_device_extension_properties(pd)? };
            if !exts.iter().any(|e| e.extension_name_as_c_str() == Ok(khr::swapchain::NAME)) {
                continue;
            }
            let families = unsafe { instance.get_physical_device_queue_family_properties(pd) };
            let family = families.iter().enumerate().find_map(|(i, f)| {
                let present = unsafe { surface_fn.get_physical_device_surface_support(pd, i as u32, surface) }.unwrap_or(false);
                (f.queue_flags.contains(vk::QueueFlags::GRAPHICS) && present).then_some(i as u32)
            });
            let Some(family) = family else { continue };
            let score = match props.device_type {
                vk::PhysicalDeviceType::DISCRETE_GPU => 3,
                vk::PhysicalDeviceType::INTEGRATED_GPU => 2,
                vk::PhysicalDeviceType::VIRTUAL_GPU => 1,
                _ => 0,
            };
            tracing::info!(index, device = name, ?props.device_type, "usable GPU");
            candidates.push((index, score, pd, family, name, props.limits));
        }
        let chosen = match gpu_index {
            Some(i) => candidates.iter().find(|c| c.0 == i).ok_or_else(|| Error::Init(format!("GPU {i} is not usable")))?,
            None => candidates.iter().max_by_key(|c| c.1).ok_or_else(|| Error::Init("no GPU supports Vulkan 1.3 with presentation to this window".into()))?,
        };
        let (_, _, physical, queue_family, device_name, limits) = chosen.clone();
        tracing::info!(device = device_name, "selected GPU");

        let priorities = [1.0f32];
        let queue_info = [vk::DeviceQueueCreateInfo::default().queue_family_index(queue_family).queue_priorities(&priorities)];
        let device_exts = [khr::swapchain::NAME.as_ptr()];
        let mut f13 = vk::PhysicalDeviceVulkan13Features::default().dynamic_rendering(true).synchronization2(true);
        let anisotropy = unsafe { instance.get_physical_device_features(physical) }.sampler_anisotropy == vk::TRUE;
        let features = vk::PhysicalDeviceFeatures::default().sampler_anisotropy(anisotropy);
        let device_info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queue_info)
            .enabled_extension_names(&device_exts)
            .enabled_features(&features)
            .push_next(&mut f13);
        let device = unsafe { instance.create_device(physical, &device_info, None)? };
        let queue = unsafe { device.get_device_queue(queue_family, 0) };
        let swapchain_fn = khr::swapchain::Device::new(&instance, &device);

        let allocator = Allocator::new(&AllocatorCreateDesc {
            instance: instance.clone(),
            device: device.clone(),
            physical_device: physical,
            debug_settings: Default::default(),
            buffer_device_address: false,
            allocation_sizes: Default::default(),
        })
        .map_err(|e| Error::Init(format!("GPU allocator: {e}")))?;

        Ok(Self {
            _entry: entry,
            instance,
            debug,
            surface_fn,
            surface,
            physical,
            device_name,
            limits,
            anisotropy,
            device,
            queue_family,
            queue,
            swapchain_fn,
            allocator: ManuallyDrop::new(Mutex::new(allocator)),
        })
    }
}

/// # Safety
/// The handles must refer to a live window.
unsafe fn create_surface(entry: &ash::Entry, instance: &ash::Instance, display: RawDisplayHandle, window: RawWindowHandle) -> Result<vk::SurfaceKHR> {
    match (display, window) {
        (RawDisplayHandle::Wayland(d), RawWindowHandle::Wayland(w)) => {
            let info = vk::WaylandSurfaceCreateInfoKHR::default().display(d.display.as_ptr()).surface(w.surface.as_ptr());
            Ok(unsafe { khr::wayland_surface::Instance::new(entry, instance).create_wayland_surface(&info, None)? })
        }
        (RawDisplayHandle::Xlib(d), RawWindowHandle::Xlib(w)) => {
            let dpy = d.display.map_or(std::ptr::null_mut(), |p| p.as_ptr());
            let info = vk::XlibSurfaceCreateInfoKHR::default().dpy(dpy.cast()).window(w.window);
            Ok(unsafe { khr::xlib_surface::Instance::new(entry, instance).create_xlib_surface(&info, None)? })
        }
        (RawDisplayHandle::Xcb(d), RawWindowHandle::Xcb(w)) => {
            let conn = d.connection.map_or(std::ptr::null_mut(), |p| p.as_ptr());
            let info = vk::XcbSurfaceCreateInfoKHR::default().connection(conn).window(w.window.get());
            Ok(unsafe { khr::xcb_surface::Instance::new(entry, instance).create_xcb_surface(&info, None)? })
        }
        (d, w) => Err(Error::Init(format!("unsupported window handles: {d:?} / {w:?}"))),
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: the renderer drops all GPU objects and waits for the device
        // to go idle before the context is dropped.
        unsafe {
            ManuallyDrop::drop(&mut self.allocator);
            self.device.destroy_device(None);
            self.surface_fn.destroy_surface(self.surface, None);
            if let Some((f, m)) = self.debug.take() {
                f.destroy_debug_utils_messenger(m, None);
            }
            self.instance.destroy_instance(None);
        }
    }
}
