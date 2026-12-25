#!/usr/bin/env python3
"""Exercise real MCP stdio messages, rollback, physical feedback, and PNG content."""
import argparse
import base64
import json
import pathlib
import struct
import subprocess
import tempfile
import os

import library_fixture


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/ergo-mcp")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="ergo-mcp-test-") as directory:
        workspace = pathlib.Path(directory) / "construction.json"
        debug_log = pathlib.Path(directory) / "bridge.log"
        debug_log.write_text("Previous log entry\n")
        environment = library_fixture.offline_mcp(dict(os.environ), pathlib.Path(directory) / "library")
        environment["ERGO_MCP_LOG_FILE"] = str(pathlib.Path(directory) / "environment.log")
        process = subprocess.Popen(
            [str(pathlib.Path(args.binary).resolve()), "--workspace", str(workspace),
             "--headless", "--local", "--log-file", str(debug_log)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            text=True,
            env=environment,
        )
        assert process.stdin is not None and process.stdout is not None and process.stderr is not None
        sequence = 0

        def rpc(method, params=None):
            nonlocal sequence
            assert process.stdin is not None and process.stdout is not None and process.stderr is not None
            sequence += 1
            process.stdin.write(json.dumps({"jsonrpc": "2.0", "id": sequence,
                                           "method": method, "params": params or {}}) + "\n")
            process.stdin.flush()
            line = process.stdout.readline()
            assert line, process.stderr.read()
            response = json.loads(line)
            assert response["id"] == sequence, response
            assert "error" not in response, response
            return response["result"]

        def call(tool_name, **arguments):
            return rpc("tools/call", {"name": tool_name, "arguments": arguments})

        try:
            initialized = rpc("initialize", {"protocolVersion": "2025-06-18",
                                            "capabilities": {}, "clientInfo": {"name": "ergo-smoke", "version": "1"}})
            assert initialized["capabilities"]["tools"]["listChanged"] is False
            names = {tool["name"] for tool in rpc("tools/list")["tools"]}
            assert rpc("ping") == {}
            assert call("place_brick")["isError"] is True
            lock = workspace.with_suffix(".mcp.lock")
            assert not lock.exists() and not workspace.exists()
            empty_review=call('get_build_feedback')['structuredContent']
            assert lock.is_file() and not workspace.exists()
            assert empty_review['observations']['piece_count']==0
            assert empty_review['suggestions'][0]['kind']=='next_step'
            techniques=call('get_building_techniques',query='Swiss chalet')['structuredContent']['techniques']
            assert any(t['id']=='interlocked-corner' for t in techniques)
            assert any(t['id']=='stepped-roof' for t in techniques)
            assert all(t['source']['url']=='https://brickbuildershandbook.com/basic-lego-techniques/' for t in techniques)
            assert {"test_stability_by_gravity", "test_visual_appearance",
                    "test_stability_by_earthquake", "test_moderate_earthquake_stability"} <= names
            result = call("place_brick", part="3003", color=4, min_corner=[2.23, 2.41, 0.04])
            assert result["structuredContent"]["overlap_free"] is True
            assert result['structuredContent']['placement']['min_corner']==[2,2,0],result
            before=workspace.read_bytes()
            noop=call('move_brick',id=1,delta=[.23,-.41,.1])
            assert noop['structuredContent']['working_copy_changed'] is False and workspace.read_bytes()==before,noop
            assert call("place_brick", part="3003", color=4, min_corner=[2, 2, 0])["isError"] is True
            assert call("list_bricks")["structuredContent"]["total"] == 1
            result = call("place_brick", part="3003", color=1, min_corner=[8, 2, 8])
            assert result["structuredContent"]["static_under_current_joint_model"] is False
            before_review=workspace.read_bytes()
            review=call('get_build_feedback',goal='A minifigure-scale house')['structuredContent']
            assert review['working_copy_changed'] is False and workspace.read_bytes()==before_review
            assert review['observations']['piece_count']==2
            assert review['visual_review']['automated_aesthetic_pass'] is False
            assert any(item['kind']=='structural' and item['action'] for item in review['suggestions']),review
            review_images=call('get_build_feedback',goal='Review the roof and proportions',include_images=True,views=['isometric'],width=320,height=240)
            assert len([item for item in review_images['content'] if item['type']=='image'])==1
            assert review_images['structuredContent']['review_brief']=='Review the roof and proportions'
            assert workspace.read_bytes()==before_review
            assert call('get_build_feedback',goal='x'*2001)['isError'] is True
            assert workspace.read_bytes()==before_review
            result = call("test_stability_by_gravity", steps=1)
            assert result["structuredContent"]["report"]["survived_declared_case"] is False
            moving=result['structuredContent']['unstable_pieces']
            assert any(piece['id']==2 and piece['part']=='3003.dat' for piece in moving),result
            # A test must not settle/mutate the working copy itself.
            floating = call("list_bricks")["structuredContent"]["bricks"][1]
            assert floating["position"][2] == 9
            visual = call("test_visual_appearance", camera={"position_world": [15, 18, 12],
                          "target_world": [5, 3, 4], "vertical_fov_degrees": 40}, width=320, height=240)
            images = [item for item in visual["content"] if item["type"] == "image"]
            assert len(images) == 1
            png = base64.b64decode(images[0]["data"])
            assert png[:8] == b"\x89PNG\r\n\x1a\n"
            assert struct.unpack(">II", png[16:24]) == (320, 240)
            assert len(png) > 1000
            call("undo")
            result = call("test_stability_by_gravity", steps=1)
            assert result["structuredContent"]["calibrated_stability_verified"] is True
            small=call('test_small_earthquake_stability',duration_s=.25,interval_s=.05,seed=17,include_images=False)['structuredContent']
            assert small['settings']['seed']==17 and small['working_copy_changed'] is False
            assert small['gravity']['unstable_pieces']==[] and small['shake']['unstable_pieces']==[],small
            contact=call('test_small_earthquake_stability',duration_s=.1,connection_model='contacts_only',include_images=False)['structuredContent']
            assert contact['calibrated_stability_verified'] is False and 'Contact-only' in contact['calibration_issue'],contact
            call('place_brick',part='3003',color=19,min_corner=[2,2,1])
            contact=call('test_small_earthquake_stability',duration_s=.1,connection_model='contacts_only',include_images=False)['structuredContent']
            assert contact['gravity']['omitted_inferred_connections']==1 and contact['calibrated_stability_verified'] is False,contact
            measured=call('test_small_earthquake_stability',duration_s=.1,include_images=False)['structuredContent']
            assert measured['gravity']['unmeasured_connections']==1 and measured['calibrated_stability_verified'] is False,measured
            estimated=call('test_small_earthquake_stability',duration_s=.1,connection_model='estimated',include_images=False)['structuredContent']
            assert estimated['estimate_model']['measured'] is False and estimated['gravity']['estimated_connections']==1,estimated
            assert estimated['calibrated_stability_verified'] is False,estimated
            assert estimated['stable_under_declared_estimates'] is True,estimated
            call('undo')
            result = call("test_stability_by_earthquake", peak_ground_acceleration_g=0.1,
                          frequency_hz=4, duration_s=0.5, include_images=False)
            report = result["structuredContent"]
            assert report["acceleration_upper_bound_g"] == 0.1
            assert report["tested_axes"] == ["X", "Y"]
            assert report["working_copy_changed"] is False
            for axis in report["reports"]:
                assert axis["report"]["shake_acceleration_bound_m_s2"] > 0
            result = call("test_moderate_earthquake_stability", include_images=False)
            assert result["structuredContent"]["preset"] == "ergo-moderate-shake-v2"
            assert call("test_stability_by_earthquake", moment_magnitude=6)["isError"] is True
            result = call("test_visual_appearance", views=["north", "top"], width=320, height=240)
            assert len([item for item in result["content"] if item["type"] == "image"]) == 2
            assert call("list_bricks")["structuredContent"]["total"] == 1
            call("place_brick", part="3003", color=1, min_corner=[8, 2, 0])
            child = call("create_group", name="Child", piece_ids=[1])["structuredContent"]["group_id"]
            parent = call("create_group", name="Assembly", piece_ids=[2], group_ids=[child])["structuredContent"]["group_id"]
            before = call("list_bricks")["structuredContent"]["bricks"]
            result = call("transform_group", group_id=parent, translation=[0, 4, 0])
            assert result["isError"] is False, result
            after = call("list_bricks")["structuredContent"]["bricks"]
            for old, new in zip(before, after):
                assert abs(new["position"][1] - old["position"][1] - 4) < 1e-9
            assert call("set_group_members", group_id=child, group_ids=[parent])["isError"] is True
            assert len(call("list_groups")["structuredContent"]["groups"]) == 2
            assert len(json.loads(workspace.read_text())["groups"]) == 2
            assert len(call("get_catalog")["structuredContent"]["catalog"]["colors"]) == 20
            assert len(call("get_catalog", include_extended=True)["structuredContent"]["catalog"]["colors"]) > 300
            # Any supported piece is found by search and placed; an estimated
            # mass is labelled as such, never as a BrickLink record.
            found = call("get_catalog", search="grille")["structuredContent"]["search"]
            assert [hit["id"] for hit in found["results"]] == ["2412b.dat"], found
            assert found["results"][0]["mass_source"].startswith("estimated:voxel-v1"), found
            derived = call("get_catalog", part="15561")
            assert derived["structuredContent"]["requested_part"]["part"] == "2412b.dat", derived
            derived = call("place_brick", part="2412b", color=47, min_corner=[16, 2, 0])
            assert derived["isError"] is False, derived
            assert call("get_catalog", part="not-a-library-part")["isError"] is True
            submodel = ("0 FILE pair.ldr\n"
                        "1 16 0 0 0 1 0 0 0 1 0 0 0 1 pillar.ldr\n"
                        "1 16 100 0 0 1 0 0 0 1 0 0 0 1 pillar.ldr\n"
                        "0 FILE pillar.ldr\n"
                        "1 16 0 -24 0 1 0 0 0 1 0 0 0 1 3003.dat\n")
            matrix = [[1, 0, 0, 25.23], [0, 1, 0, -5.3], [0, 0, 1, 0], [0, 0, 0, 1]]
            result = call("place_submodel", document=submodel, transform=matrix, color=14)
            assert result["isError"] is False, result
            stored = json.loads(workspace.read_text())
            assert stored["format"] == "ergo-construction-1" and "bricks" not in stored
            assert len(stored["pieces"]) == 5
            assert any(name.endswith("pillar.ldr") for name in stored["model"]["definitions"])
            added = call("list_bricks")["structuredContent"]["bricks"][-2:]
            assert [brick["color"] for brick in added] == [14, 14]
            assert all(abs(brick['position'][0]-x)<1e-9 for brick,x in zip(added,[25,30]))
            assert all(abs(brick['position'][1]+5)<1e-9 for brick in added)
            before = workspace.read_bytes()
            assert call("place_submodel", document=submodel, transform=matrix, color=14)["isError"] is True
            assert workspace.read_bytes() == before, "Failed submodel placement must roll back"
            matrix[3][0] = 1
            assert call("place_submodel", document=submodel, transform=matrix)["isError"] is True
            native={"format":"ergo-model-1","schema":2,"root":"block","definitions":{"block":[{
                "target":{"kind":"part","id":"3003.dat"},"color":2,
                "transform":[[1,0,0,60],[0,1,0,0],[0,0,1,1],[0,0,0,1]]}]}}
            native_result=call("place_submodel",model=native)
            assert not native_result.get("isError"),native_result
            before=workspace.read_bytes()
            for linear in [[[-1,0,0],[0,1,0],[0,0,1]],[[2,0,0],[0,1,0],[0,0,1]],[[1,.2,0],[0,1,0],[0,0,1]]]:
                invalid=[row+[translation] for row,translation in zip(linear,[200,0,0])]+[[0,0,0,1]]
                assert call('place_submodel',model=native,transform=invalid)['isError'] is True
                assert workspace.read_bytes()==before
            cancelling={'format':'ergo-model-1','schema':2,'root':'main','definitions':{
                'main':[{'target':{'kind':'definition','id':'half'},'transform':[[2,0,0,0],[0,2,0,0],[0,0,2,0],[0,0,0,1]]}],
                'half':[{'target':{'kind':'part','id':'3003.dat'},'color':19,'transform':[[.5,0,0,40],[0,.5,0,0],[0,0,.5,.5],[0,0,0,1]]}]}}
            assert call('place_submodel',model=cancelling)['isError'] is True
            assert workspace.read_bytes()==before
            assert call("place_submodel",ldraw=submodel).get("isError"),"Retired protocol argument must not remain accepted"
            # Editing and group membership are not capped by the dynamics engine's
            # 5,000-body limit; account-specific admission remains server-owned.
            large={"format":"ergo-model-1","schema":2,"root":"main","definitions":{"main":[{
                "target":{"kind":"part","id":"3003.dat"},"color":19,
                "transform":[[1,0,0,200+3*(i%100)],[0,1,0,200+3*(i//100)],[0,0,1,1],[0,0,0,1]]
            } for i in range(5001)]}}
            assert not call("place_submodel",model=large).get("isError")
            assert call("list_bricks")["structuredContent"]["total"]==5007
            assert not call("create_group",name="Large authoring group",piece_ids=list(range(7,5008))).get("isError")
            assert workspace.exists()
            print("MCP smoke passed: tool discovery, collision rollback, gravity, camera PNGs, earthquakes, native/imported models, canonical storage, and editing/grouping above 5,000 bricks.")
        finally:
            process.stdin.close()
            process.wait(timeout=10)
            stderr = process.stderr.read()
            assert process.returncode == 0, stderr
        diagnostics = debug_log.read_text()
        assert diagnostics.startswith("Previous log entry\n")
        assert not pathlib.Path(environment["ERGO_MCP_LOG_FILE"]).exists()
        assert "bridge.discovery.ready" in diagnostics
        assert "tool.start name=get_build_feedback" in diagnostics
        assert "wasm.job.dispatched tool=place_brick" in diagnostics
        # The browser hands off the proposal before the native worker starts saving it.
        placements = [call.partition("tool.finish name=place_brick")[0]
                      for call in diagnostics.split("tool.start name=place_brick\n")[1:]]
        placement = next(call for call in placements if "wasm.update.finish" in call)
        assert (placement.index("wasm.job.result tool_error=false")
                < placement.index("wasm.update.start") < placement.index("wasm.update.finish"))
        assert "bridge.exit ok=true" in diagnostics
        assert "A minifigure-scale house" not in diagnostics
        assert "tool.start" not in stderr


if __name__ == "__main__":
    main()
