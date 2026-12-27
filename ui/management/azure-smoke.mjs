import assert from "node:assert/strict";
import { join } from "node:path";

// Use the real UI and synthetic retail schema. Stand in for the Windows CLI
// bridge so the deployment review is testable without an Azure subscription.
export async function azureScreens(browser, url, password) {
  const page = await browser.newPage({viewport:{width:1440,height:925}});
  page.setDefaultTimeout(15000);
  try {
    await page.route(url + "/", async route => {
      const response = await route.fetch();
      const body = (await response.text()).replace("<head>", '<head><meta name="studio-user" content="admin">');
      await route.fulfill({response,body});
    });
    await page.addInitScript(() => {
      const bridge = new EventTarget();
      window.azureCalls = [];
      bridge.postMessage = request => {
        const {id,command} = request;
        if (command) window.azureCalls.push(command);
        const result = {
          subscriptions: [{name:"Studio sandbox",id:"11111111-2222-3333-4444-555555555555"}],
          apps: [{name:"retail-demo",group:"rg-retail",region:"North Europe"}],
          options: {groups:["rg-retail"],regions:["northeurope","westeurope"]},
          inspect: {host:"retail-demo.azurewebsites.net",enabled:true,functions:[
            {name:"GetOrders",managed:true},{name:"GetProducts",managed:true},{name:"InvoiceWebhook",managed:false}]},
        }[command];
        queueMicrotask(() => bridge.dispatchEvent(new MessageEvent("message",{data:{id,saved:false,result}})));
      };
      window.chrome.webview = bridge;
    });
    const button = name => page.getByRole("button",{name,exact:true});
    const shot = async name => {
      if (process.env.STUDIO_SHOTS)
        await page.screenshot({path:join(process.env.STUDIO_SHOTS,name+".png")});
    };
    await page.goto(url);
    await page.getByLabel("Password",{exact:true}).fill(password);
    await button("Sign in").click();
    await page.locator('.tree [title="retail.orders"]').click({button:"right"});
    await page.getByRole("menuitem",{name:"Integration builder"}).click();
    await button("Azure Functions").click();
    const form = page.locator(".ig-azure");
    await button("Use Azure CLI").click();
    await form.getByLabel("Subscription").selectOption({index:1});
    await button("New app").click();
    await form.getByLabel("Resource group").selectOption("rg-retail");
    await form.getByLabel("Flex Consumption region").selectOption("northeurope");
    await form.getByLabel("New Function App").fill("retail-orders-demo");
    await form.getByLabel("New storage account").fill("retail.orders.demo");
    assert.equal(await form.getByLabel("New storage account").inputValue(),"retailordersdemo");
    assert.ok(await button("Create app and publish").isDisabled());
    await form.getByLabel(/Create these resources/).check();
    assert.ok(await button("Create app and publish").isEnabled());
    await shot("azure-create");
    await button("Existing app").click();
    await form.locator(".az-target select").selectOption("retail-demo");
    await form.getByText("InvoiceWebhook").waitFor();
    await form.getByLabel("Function name").fill("InvoiceWebhook");
    assert.ok(await form.getByRole("checkbox").isDisabled());
    await form.getByLabel("Function name").fill("GetOrders");
    await form.getByLabel(/Update only/).check();
    assert.ok(await button("Update function").isEnabled());
    await form.getByLabel("Function name").fill("GetOrderDetails");
    assert.ok(await button("Add function").isDisabled());
    await form.getByLabel(/Add one function/).check();
    await button("Add function").scrollIntoViewIfNeeded();
    await shot("azure-add");
    assert.deepEqual(await page.evaluate(()=>window.azureCalls),["subscriptions","apps","options","apps","inspect"]);
    await page.keyboard.press("Escape");
    await button("Sign out").click();
    await button("Sign in").waitFor();
    console.log("Azure creation and protected function UI checks passed");
  } finally { await page.close(); }
}
