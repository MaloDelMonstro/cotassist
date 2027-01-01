pkgname=iskra-assistant
pkgver=0.1.0
pkgrel=1
pkgdesc="Локальный офлайн voice assistant for KDE/Wayland"
arch=('x86_64')
url="https://github.com/MaloDelMonstro/cotassist"
license=('MIT')
makedepends=('cargo')
depends=('kde-cli-tools' 'pipewire' 'pipewire-pulse')
optdepends=(
  'llama-cpp: локальная GGUF-модель'
  'whisper.cpp: локальное распознавание речи'
  'piper-tts: качественный локальный синтез речи'
  'espeak-ng: резервный синтез речи'
  'playerctl: управление медиаплеером'
  'grim: снимки экрана Wayland'
)
source=("git+$url.git#branch=main")
sha256sums=('SKIP')

build() {
  cd "$srcdir/cotassist"
  cargo build --release --locked
}

package() {
  cd "$srcdir/cotassist"
  install -Dm0755 target/release/iskra "$pkgdir/usr/bin/iskra"
  install -Dm0644 packaging/iskra.desktop "$pkgdir/etc/xdg/autostart/iskra.desktop"
  install -Dm0644 packaging/iskra.service "$pkgdir/usr/lib/systemd/user/iskra.service"
  install -Dm0644 README.md "$pkgdir/usr/share/doc/$pkgname/README.md"
}
