output "scheduling" {
  value = google_compute_instance.this.scheduling[0]
}

output "boot_disk" {
  value = google_compute_instance.this.boot_disk[0]
}
