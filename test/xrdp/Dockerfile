# Throwaway RDP server for local testing: xrdp + Xfce, user rdm / password rdm.
FROM ubuntu:24.04
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      xrdp xorgxrdp xfce4 xfce4-terminal dbus-x11 xauth ssl-cert \
 && rm -rf /var/lib/apt/lists/* \
 && adduser xrdp ssl-cert \
 && useradd -m -s /bin/bash rdm && echo 'rdm:rdm' | chpasswd \
 && echo 'xfce4-session' > /home/rdm/.xsession && chown rdm:rdm /home/rdm/.xsession
EXPOSE 3389
CMD ["/bin/sh", "-c", "rm -f /var/run/xrdp/*.pid; mkdir -p /run/dbus && dbus-daemon --system --fork; xrdp-sesman && exec xrdp --nodaemon"]
