#[cfg(test)]
mod tests {
    #[test]
    fn required_encoders_are_available() {
        for name in ["h264_nvenc", "libopus"] {
            assert!(ffmpeg_next::encoder::find_by_name(name).is_some(), "{name}");
        }
    }
}
