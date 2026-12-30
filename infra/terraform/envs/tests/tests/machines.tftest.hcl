mock_provider "google" {
  mock_data "google_iam_policy" {
    defaults = { policy_data = "{}" }
  }
}

variables {
  project_id = "example-project"
}

run "no_machine_by_default" {
  command = plan

  assert {
    condition     = length(module.vm) == 0
    error_message = "A plain apply must not create machines."
  }
}

run "every_machine_is_bounded" {
  command = plan

  variables {
    systems = ["linux", "linux-arm", "windows"]
    run_id  = "20260101-000000-abcdef0"
  }

  assert {
    condition     = length(module.vm) == 3
    error_message = "Expected one machine for each system."
  }
  assert {
    condition = alltrue([for vm in module.vm :
      vm.scheduling.instance_termination_action == "DELETE" &&
      vm.scheduling.max_run_duration[0].seconds == 9000 &&
      !vm.scheduling.automatic_restart &&
      vm.boot_disk.auto_delete
    ])
    error_message = "Every machine and its disk must be deleted by Google Cloud."
  }
}

run "machines_need_a_run" {
  command = plan

  variables {
    systems = ["linux"]
  }

  expect_failures = [var.run_id]
}

run "unknown_system_is_rejected" {
  command = plan

  variables {
    systems = ["macos"]
    run_id  = "20260101-000000-abcdef0"
  }

  expect_failures = [var.systems]
}
