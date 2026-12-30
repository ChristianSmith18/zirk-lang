resource "google_compute_instance" "this" {
  name         = var.name
  zone         = var.zone
  machine_type = var.machine_type
  labels       = var.labels
  metadata     = var.metadata

  boot_disk {
    auto_delete = true
    initialize_params {
      image  = var.image
      size   = var.disk_size_gb
      type   = var.disk_type
      labels = var.labels
    }
  }

  network_interface {
    subnetwork = var.subnetwork
    nic_type   = "GVNIC"
    # Temporary address, only for outbound downloads.
    access_config {}
  }

  service_account {
    email  = var.service_account_email
    scopes = ["cloud-platform"]
  }

  scheduling {
    # A restart would run everything again.
    automatic_restart           = false
    on_host_maintenance         = "MIGRATE"
    instance_termination_action = "DELETE"
    max_run_duration {
      seconds = var.max_minutes * 60
    }
  }

  shielded_instance_config {
    enable_vtpm                 = true
    enable_integrity_monitoring = true
  }
}

# Lets the machine delete itself, and no other machine.
resource "google_compute_instance_iam_member" "self" {
  zone          = google_compute_instance.this.zone
  instance_name = google_compute_instance.this.name
  role          = "roles/compute.instanceAdmin.v1"
  member        = "serviceAccount:${var.service_account_email}"
}
