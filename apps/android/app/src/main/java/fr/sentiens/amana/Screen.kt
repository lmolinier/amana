package fr.sentiens.amana

import android.content.Intent
import android.view.View
import android.view.ViewGroup
import androidx.recyclerview.widget.RecyclerView

/** One tab of the app. */
abstract class Screen(val act: MainActivity) {
    abstract val root: View
    /** The tab was opened (again). */
    open fun onShow() {}
    /** The tab was left, or the activity is going away. */
    open fun onHide() {}
    /** Back was pressed: true if the screen used it (to go up a folder, close a selection…). */
    open fun onBack(): Boolean = false
    open fun onResult(code: Int, result: Int, data: Intent?) {}
}

class Holder(view: View) : RecyclerView.ViewHolder(view)

/** A list of items whose views are built in code. */
class Rows<T>(
    private val build: (Int) -> View,
    private val bind: (View, T) -> Unit,
    private val kind: (T) -> Int = { 0 },
) : RecyclerView.Adapter<Holder>() {
    var items: List<T> = emptyList()
        set(value) { field = value; notifyDataSetChanged() }

    override fun getItemCount() = items.size
    override fun getItemViewType(position: Int) = kind(items[position])
    override fun onCreateViewHolder(parent: ViewGroup, type: Int) = Holder(build(type))
    override fun onBindViewHolder(holder: Holder, position: Int) = bind(holder.itemView, items[position])
}
