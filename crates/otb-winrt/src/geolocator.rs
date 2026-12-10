//! Windows geolocation lookup wrapper (`native/src/system/Weather.cpp:20-90`).

use thiserror::Error;
use windows::Devices::Geolocation::{GeolocationAccessStatus, Geolocator, PositionAccuracy};

use crate::service::ComApartment;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoPosition {
    pub latitude: f64,
    pub longitude: f64,
}

#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum GeolocatorError {
    #[error("위치 접근 권한이 거부되었습니다")]
    Denied,
    #[error("위치 서비스가 응답하지 않았습니다")]
    Unavailable,
}

pub trait GeolocatorBackend: Send + Sync {
    fn current_position(&self) -> Result<GeoPosition, GeolocatorError>;
}

pub struct FakeGeolocatorBackend {
    pub result: Result<GeoPosition, GeolocatorError>,
}

impl GeolocatorBackend for FakeGeolocatorBackend {
    fn current_position(&self) -> Result<GeoPosition, GeolocatorError> {
        self.result.clone()
    }
}

pub struct WinRtGeolocatorBackend;

impl GeolocatorBackend for WinRtGeolocatorBackend {
    fn current_position(&self) -> Result<GeoPosition, GeolocatorError> {
        let _com = ComApartment::mta();
        let access = Geolocator::RequestAccessAsync()
            .and_then(|op| op.join())
            .map_err(|_| GeolocatorError::Unavailable)?;
        if access != GeolocationAccessStatus::Allowed {
            return Err(GeolocatorError::Denied);
        }

        let locator = Geolocator::new().map_err(|_| GeolocatorError::Unavailable)?;
        let _ = locator.SetDesiredAccuracy(PositionAccuracy::Default);
        let pos = locator
            .GetGeopositionAsync()
            .and_then(|op| op.join())
            .map_err(|_| GeolocatorError::Unavailable)?;
        let coord = pos.Coordinate().map_err(|_| GeolocatorError::Unavailable)?;
        let point = coord.Point().map_err(|_| GeolocatorError::Unavailable)?;
        let basic = point.Position().map_err(|_| GeolocatorError::Unavailable)?;
        Ok(GeoPosition {
            latitude: basic.Latitude,
            longitude: basic.Longitude,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returns_fake_coordinates_and_maps_denied() {
        let ok_geo = FakeGeolocatorBackend {
            result: Ok(GeoPosition {
                latitude: 37.5665,
                longitude: 126.9780,
            }),
        };
        let pos = ok_geo.current_position().expect("position");
        assert!((pos.latitude - 37.5665).abs() < 1e-6);

        let denied = FakeGeolocatorBackend {
            result: Err(GeolocatorError::Denied),
        };
        assert_eq!(denied.current_position(), Err(GeolocatorError::Denied));
    }
}
