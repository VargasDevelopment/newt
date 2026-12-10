"""Link the offline A4 Rust application into the pinned S3 SDK image."""

Import('env')

env.Append(LIBS=[env.File('$PROJECT_DIR/.build/a4/target/xtensa-esp32s3-none-elf/release/libnewt_app_image.a')],
           LINKFLAGS=["-Wl,-u,newt_a4_image_descriptor"])
